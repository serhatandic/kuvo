//! Folded, everything that waits is one row of the block on the message box. A card opens itself once, as it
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
        // (What nobody waits for any more has no line to fold to.)
        self.close_taken_back(cx);
        // (Nor has an answer you were changing: it stays as it was.)
        if self.answering.is_none() && let Some(changing) = self.changing.clone() {
            self.drop_ask(&changing.id, cx);
        }
        self.folded = self.is_asking();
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

    pub(super) fn unfold(&mut self, cx: &mut Context<Self>) {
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
        let shown = ask.shown();
        let title = match self.asker.as_ref().and_then(|asker| asker.name.as_ref()) {
            Some(name) if !shown.title.contains(name.as_ref()) => format!("{name}: {}", shown.title),
            _ => shown.title.clone(),
        };
        let lead = self.lead(ask, &shown, px(16.));
        let (waits, count) = self.among.as_ref().map_or_else(|| (self.waits_for_answer(), self.place.count()), |among| (among.waits, among.count));
        AskFold::new(self.named("ask-stack"), lead, title)
            .detail(match ask {
                Ask::Permission(permission) => permission.command.as_ref().and_then(|command| command.lines().next()).map(str::to_owned),
                _ => None,
            })
            .waits(waits)
            .more(count.saturating_sub(1))
            .on_click(cx.listener(|this, _, window, cx| this.open(window, cx)))
            .into_any_element()
    }

    /// Who asks: the bot's face or the agent's mark. What Kuvo asks for the Vault keeps its lock,
    /// which nothing an agent asks can have; a page, an integration and what's proposed have their
    /// own icon too, but for a proposal where others can propose.
    pub(super) fn lead(&self, ask: &Ask, shown: &Shown, size: gpui::Pixels) -> AskLead {
        // A new bot, or one that would go: the card is about its face.
        if size == kuvo_ui::ask::LEAD && let Some((id, look)) = self.row_look() {
            return AskLead::Face(crate::areas::bot_face(id, look, proposal::FACE));
        }
        if let Ask::Other { id, proposal: Some(proposal), .. } = ask && let Some(look) = &proposal.look {
            let size = if size == kuvo_ui::ask::LEAD { proposal::FACE } else { size };
            return AskLead::Face(crate::areas::bot_face(id, look, size));
        }
        let proposed = matches!(ask, Ask::Other { proposal: Some(_), .. });
        let own = matches!(ask, Ask::Project { .. } | Ask::Vault(_) | Ask::Browser(_) | Ask::Elicitation(_)) || shown.about == "page";
        match &self.asker {
            _ if own => icon(&shown.about).into(),
            // (Another session's: the agent that works there.)
            _ if shown.place.is_some() => shown.from.as_ref().and_then(|from| AskLead::agent(from.provider.as_deref()?)).unwrap_or_else(|| icon(&shown.about).into()),
            Some(Asker { name, face: Some(face) }) if !proposed || name.is_some() => AskLead::Face(face(size)),
            _ if proposed => icon(&shown.about).into(),
            _ => shown.from.as_ref().and_then(|from| AskLead::agent(from.provider.as_deref()?)).unwrap_or_else(|| icon(&shown.about).into()),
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
pub(super) fn icon(about: &str) -> IconName {
    match about {
        "vault" => IconName::Lock,
        "page" => IconName::Globe,
        "command" => IconName::Terminal,
        "files" => IconName::Pencil,
        "folder" => IconName::Folder,
        "permission" => IconName::Hand,
        "integration" => IconName::Grid,
        "reset" => IconName::Refresh,
        "question" | "other" => IconName::Question,
        proposed => crate::proposal::icon(proposed),
    }
}

/// `card` over the message box while it's open: a card of its own, apart from what's under it.
pub fn open_over(card: &Entity<AskCard>, cx: &App) -> Option<AnyElement> {
    card.read(cx).is_open().then(|| div().min_h_0().pb(space::S2).flex().flex_col().child(card.clone()).into_any_element())
}

/// `card` while it's folded: a row of the block on the message box ([`kuvo_ui::OnBox`]).
pub fn on_box(card: &Entity<AskCard>, cx: &App) -> Option<AnyElement> {
    let shown = card.read(cx);
    (shown.is_asking() && !shown.is_open()).then(|| card.clone().into_any_element())
}

/// `card` where nothing else stands on the message box.
pub fn over(card: &Entity<AskCard>, cx: &App) -> Option<AnyElement> {
    open_over(card, cx).or_else(|| Some(kuvo_ui::OnBox::new().child(on_box(card, cx)?).into_any_element()))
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
