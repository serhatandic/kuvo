//! Where in the Marketplace the window is: its home, or one of the pages over it. The window's
//! Back and Forward go through them as they go through conversations.

use super::*;

/// A page over the Marketplace's home, as the window's history keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Skill(String),
    Update(String),
    App(String),
    Deleted,
    Import,
    /// What a link pasted in the field led to.
    Look(String),
}

impl Place {
    fn key(&self) -> String {
        match self {
            Self::Skill(id) => format!("skill:{id}"),
            Self::Update(id) => format!("update:{id}"),
            Self::App(id) => format!("app:{id}"),
            Self::Deleted => "deleted".into(),
            Self::Import => "import".into(),
            Self::Look(text) => format!("look:{text}"),
        }
    }

    fn of(key: &str) -> Option<Self> {
        match key.split_once(':') {
            Some(("skill", id)) => Some(Self::Skill(id.into())),
            Some(("update", id)) => Some(Self::Update(id.into())),
            Some(("app", id)) => Some(Self::App(id.into())),
            Some(("look", text)) => Some(Self::Look(text.into())),
            None if key == "deleted" => Some(Self::Deleted),
            None if key == "import" => Some(Self::Import),
            _ => None,
        }
    }
}

impl MarketplaceView {
    /// The page shown now; none for the home, and for what's asked over a page.
    pub fn place(&self) -> Option<String> {
        if self.import.is_some() {
            return Some(Place::Import.key());
        }
        let place = match &self.sheet {
            Some(Sheet::Skill(sheet)) => Place::Skill(sheet.id.clone()),
            Some(Sheet::Update(sheet)) => Place::Update(sheet.id.clone()),
            Some(Sheet::App(sheet)) => Place::App(sheet.id.clone()),
            Some(Sheet::Deleted) => Place::Deleted,
            _ => Place::Look(self.home.found.as_ref()?.text().to_owned()),
        };
        Some(place.key())
    }

    /// The page the window went back or on to. A link's is looked at again: what was there may
    /// have changed, and its words are in the field as they were.
    pub fn go_to(&mut self, place: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if self.place().as_deref() == place {
            return;
        }
        // (A sign-in under way ends with its page, as closing it does.)
        self.close_sheet(cx);
        self.dismiss_import(cx);
        match place.and_then(Place::of) {
            Some(Place::Skill(id)) => self.open_skill(&id, window, cx),
            Some(Place::Update(id)) => self.open_update(&id, window, cx),
            Some(Place::App(id)) => self.open_app(&id, window, cx),
            Some(Place::Deleted) => self.open_deleted(window, cx),
            Some(Place::Import) => self.open_import(window, cx),
            Some(Place::Look(text)) => {
                if self.home.found.as_ref().is_some_and(|found| found.text() == text) {
                    self.resume_add(window, cx);
                } else {
                    self.look_at(text, window, cx);
                }
            }
            None if self.home.found.is_some() => self.clear_field(cx),
            None => {}
        }
        cx.notify();
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_found_again_from_what_the_history_keeps() {
        let places = [
            Place::Skill("release".into()),
            Place::Update("release".into()),
            Place::App("linear".into()),
            Place::Deleted,
            Place::Import,
            Place::Look("https://github.com/northlight/skills".into()),
        ];
        for place in places {
            assert_eq!(Place::of(&place.key()), Some(place));
        }
        assert_eq!(Place::of("something newer:x"), None);
    }
}
