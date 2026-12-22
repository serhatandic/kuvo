//! Folded, everything that waits is one line on the message box. A card opens itself once, as it
//! comes; from then on the person opens and folds it.
use std::collections::HashSet;

use super::*;
use kuvo_ui::{AskFold, AskLead};

/// The asks folded away while the app runs, so opening their conversation again leaves them so.
#[derive(Default)]
struct Folded(HashSet<(String, String)>);

impl gpui::Global for Folded {}

impl AskCard {
    fn key(&self, ask: &str) -> (String, String) {
        (self.scope.clone().unwrap_or_else(|| self.session.clone()), ask.to_owned())
    }

    fn was_folded(&self, ask: &str, cx: &App) -> bool {
        cx.try_global::<Folded>().is_some_and(|folded| folded.0.contains(&self.key(ask)))
    }

    /// Whether the card itself shows, not its line.
    pub fn is_open(&self) -> bool {
        self.is_asking() && !self.folded
    }

    /// Folds the card to its line: what's written in it stays.
    pub fn fold(&mut self, cx: &mut Context<Self>) {
        if !self.is_open() {
            return;
        }
        self.folded = true;
        let keys: Vec<_> = self.asks.iter().map(|ask| self.key(ask.id())).collect();
        cx.default_global::<Folded>().0.extend(keys);
        cx.notify();
    }

    /// Opens it from its line, with the keyboard.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_asking() {
            return;
        }
        self.unfold(cx);
        self.quiet_since = Some(cx.background_executor().now());
        window.focus(&self.first_focus(cx), cx);
        cx.notify();
    }

    /// Escape in one of its fields folds it as it does anywhere on the card.
    pub(super) fn fold_on_escape(&self, field: &Entity<TextField>, cx: &mut Context<Self>) {
        cx.subscribe(field, |this, _, event: &TextFieldEvent, cx| {
            if matches!(event, TextFieldEvent::Cancel) { this.fold(cx); }
        }).detach();
    }

    fn unfold(&mut self, cx: &mut Context<Self>) {
        self.folded = false;
        let keys: Vec<_> = self.asks.iter().map(|ask| self.key(ask.id())).collect();
        let folded = cx.default_global::<Folded>();
        for key in &keys {
            folded.0.remove(key);
        }
    }

    /// What's new among the asks opens the card once: at its line while the person writes, so
    /// nothing they type can answer it. A card that's open stays on what it shows.
    pub(super) fn arrived(&mut self, before: &HashSet<String>, cx: &mut Context<Self>) {
        let mut new = self.asks.iter().enumerate().filter(|(_, ask)| !before.contains(ask.id()) && !self.was_folded(ask.id(), cx)).map(|(at, _)| at);
        let Some(first) = new.next() else {
            // (Opened again: as it was left.)
            self.folded |= before.is_empty();
            return;
        };
        let open = !before.is_empty() && !self.folded;
        if open {
            return;
        }
        if self.writing {
            self.folded = false;
            self.fold(cx);
        } else {
            self.unfold(cx);
            self.place.show(first);
        }
    }

    pub(super) fn fold_line(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(ask) = self.shown() else { return div().into_any_element() };
        let title = match &self.asker {
            Some(asker) => format!("{}: {}", asker.name, title(ask)),
            None => title(ask),
        };
        let lead = self.lead(ask, px(16.));
        AskFold::new(self.named("ask-stack"), lead, title)
            .waits(self.waits_for_answer())
            .more(self.place.count().saturating_sub(1))
            .on_click(cx.listener(|this, _, window, cx| this.open(window, cx)))
            .into_any_element()
    }

    /// Who asks: the bot's face where several can ask, else what it's about. What Kuvo asks for the
    /// Vault keeps its lock, which nothing an agent asks can have.
    pub(super) fn lead(&self, ask: &Ask, size: gpui::Pixels) -> AskLead {
        match &self.asker {
            Some(asker) if !matches!(ask, Ask::Vault(_)) => AskLead::Face((asker.face)(size)),
            _ => icon(ask).into(),
        }
    }

    pub(super) fn fold_button(&self, cx: &mut Context<Self>) -> AnyElement {
        Button::icon_only(SharedString::from(self.named("ask-collapse")), IconName::ChevronDown, "Fold")
            .accessible_name("Fold")
            .tooltip_keys("esc")
            .size(ButtonSize::Small)
            .on_click(cx.listener(|this, _, _, cx| this.fold(cx)))
            .into_any_element()
    }
}

/// What an ask is about, at its start. The lock is only the Vault's.
pub(super) fn icon(ask: &Ask) -> IconName {
    match ask {
        Ask::Vault(_) => IconName::Lock,
        Ask::Browser(_) => IconName::Globe,
        Ask::Permission(permission) if permission.command.is_some() => IconName::Terminal,
        Ask::Permission(permission) if !permission.files.is_empty() => IconName::Pencil,
        Ask::Permission(permission) if permission.folder.is_some() || permission.posted => IconName::Folder,
        Ask::Permission(_) => IconName::Hand,
        Ask::Elicitation(_) => IconName::Grid,
        Ask::Other { proposal: Some(proposal), .. } => crate::proposal::icon(&proposal.kind),
        _ => IconName::Question,
    }
}

/// What an ask says in one line.
pub(super) fn title(ask: &Ask) -> String {
    match ask {
        Ask::Permission(permission) => permission.title.clone(),
        Ask::Question(question) => question.questions.first().map_or_else(|| question.title.clone(), |asked| asked.question.clone()),
        Ask::Browser(question) => question.title.clone(),
        Ask::Vault(vault) => vault.suggested_title.clone().unwrap_or_else(|| vault.title.clone()),
        Ask::Elicitation(ask) => ask.title.clone(),
        Ask::Other { title, .. } => title.clone(),
        Ask::Unknown => String::new(),
    }
}

/// A question's title and the line under it: the one it asks, else how many there are.
pub(super) fn asked_title(question: &Question) -> (String, Option<String>) {
    match question.questions.as_slice() {
        [asked] => (asked.question.clone(), asked.title.clone().or_else(|| Some(question.title.clone()))),
        several => (format!("{} questions", several.len()), None),
    }
}

/// `card` over the message box while anything waits: apart from it, or folded, on its edge.
pub fn over(card: &Entity<AskCard>, cx: &App) -> Option<AnyElement> {
    let shown = card.read(cx);
    let open = shown.is_open();
    shown.is_asking().then(|| div().when(open, |d| d.min_h_0().pb(space::S2)).when(!open, |d| d.flex_none()).flex().flex_col().child(card.clone()).into_any_element())
}

/// The message box and the card over it, as their view draws them: the keyboard is the message
/// box's until the person goes to the card (a press, or Shift+Tab), writing folds the card, and
/// one that folds or goes gives the keyboard back.
#[derive(Default)]
pub struct Beside {
    open: bool,
    written: Option<String>,
}

impl Beside {
    pub fn keep(&mut self, cards: &[Entity<AskCard>], composer: &Entity<crate::composer::Composer>, window: &mut Window, cx: &mut App) {
        let field = composer.focus_handle(cx);
        let written = composer.read(cx).text(cx).to_owned();
        let writing = field.contains_focused(window, cx) && !written.trim().is_empty();
        let typed = writing && self.written.as_ref().is_some_and(|before| *before != written);
        self.written = Some(written);
        for card in cards {
            card.update(cx, |card, cx| {
                card.writing = writing;
                if typed { card.fold(cx); }
            });
        }
        let open = cards.iter().any(|card| card.read(cx).is_open());
        let had = std::mem::replace(&mut self.open, open);
        let gone = |card: &Entity<AskCard>| !card.read(cx).is_open() && card.read(cx).focus.contains_focused(window, cx);
        if had && cards.iter().any(gone) {
            window.focus(&field, cx);
        }
    }

    /// Shift+Tab in the message box goes to the card nearest it. Whether it did.
    pub fn enter(event: &KeyDownEvent, cards: &[Entity<AskCard>], composer: &Entity<crate::composer::Composer>, window: &mut Window, cx: &mut App) -> bool {
        let modifiers = event.keystroke.modifiers;
        if event.keystroke.key != "tab" || !modifiers.shift || modifiers.control || modifiers.alt || modifiers.platform || !composer.focus_handle(cx).contains_focused(window, cx) {
            return false;
        }
        let Some(card) = cards.iter().rev().find(|card| card.read(cx).is_asking()) else { return false };
        card.update(cx, |card, cx| card.open(window, cx));
        cx.stop_propagation();
        true
    }
}
