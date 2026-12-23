//! A group chat's asks as one card: its bots ask on their own computers, each with an [`AskCard`]
//! that's fed and answered there, and one of them shows at a time. What someone waits for comes
//! first, then the oldest.
use super::*;

/// Which of a chat's asks a card shows, and the way to the others.
pub(super) struct Among {
    pub index: usize,
    pub count: usize,
    /// Whether any of them has something standing still.
    pub waits: bool,
    pub show: Page,
}

type Page = Rc<dyn Fn(usize, &mut App)>;

#[derive(Default)]
pub struct Several {
    place: AskPlace,
    /// Whether the card was open, not folded, as this last looked.
    open: bool,
}

/// One of the asks: its card, and its place in that.
struct One {
    id: String,
    card: usize,
    at: usize,
    waits: bool,
    since: f64,
}

fn all(cards: &[Entity<AskCard>], cx: &App) -> Vec<One> {
    let mut all: Vec<One> = cards.iter().enumerate().flat_map(|(n, card)| {
        let card = card.read(cx);
        card.asks.iter().enumerate().map(move |(at, ask)| {
            let shown = ask.shown();
            One { id: format!("{}/{}", card.session, ask.id()), card: n, at, waits: shown.waits, since: shown.at.unwrap_or(0.) }
        })
    }).collect();
    all.sort_by(|a, b| b.waits.cmp(&a.waits).then(a.since.total_cmp(&b.since)));
    all
}

impl Several {
    /// The card to draw, of the chat's `cards` as they are now; `show` pages to another.
    pub fn current(&mut self, cards: &[Entity<AskCard>], show: impl Fn(usize, &mut App) + 'static, cx: &mut App) -> Option<Entity<AskCard>> {
        let all = all(cards, cx);
        let was = self.place.shown().map(str::to_owned);
        let new = all.iter().position(|one| !self.place.waiting.contains(&one.id) && cards[one.card].read(cx).is_open());
        self.place.update(all.iter().map(|one| one.id.clone()).collect());
        let own = |place: &AskPlace, cx: &App| all.get(place.index()?).map(|one| cards[one.card].read(cx).is_open());
        // Open, it stays on what it shows, and goes on open once that's answered. Folded, what's
        // new opens it.
        let mut open = if self.place.shown() == was.as_deref() { own(&self.place, cx).unwrap_or(false) } else { self.open };
        if !open && let Some(new) = new {
            self.place.show(new);
            open = true;
        }
        self.open = open;
        let index = self.place.index()?;
        let one = &all[index];
        // (Another's card, where one was just answered.)
        if was.is_some_and(|was| was != one.id && !all.iter().any(|one| one.id == was)) {
            cards[one.card].update(cx, |card, cx| card.follows(cx));
        }
        let among = Among { index, count: all.len(), waits: all.iter().any(|one| one.waits), show: Rc::new(show) };
        for (n, card) in cards.iter().enumerate() {
            if card.read(cx).is_asking() && card.read(cx).is_open() != open {
                card.update(cx, |card, cx| if open { card.unfold(cx) } else { card.fold(cx) });
            }
            if n == one.card && card.read(cx).place.index() != Some(one.at) {
                card.update(cx, |card, cx| card.show(one.at, cx));
            }
        }
        let card = cards[one.card].clone();
        card.update(cx, |card, _| card.among = Some(among));
        Some(card)
    }

    /// Pages to the ask at `index`.
    pub fn show(&mut self, index: usize) {
        self.place.show(index);
    }
}
