//! Picks of several under a choice (`many`): some of your bots, each by its face, with its computer
//! where that tells it apart. A few are drawn side by side; more are a list that's searched, every
//! row with its computer (`place`), which keeps its height however many there are.
use super::*;
use kuvo_ui::{PickerItem, PickerList, SearchField, text_field::PastEdge};

/// The most drawn side by side.
const FEW: usize = 8;

/// The search over a list of picks, and the row the keyboard is on.
pub(super) struct Picks {
    search: Entity<TextField>,
    at: Option<usize>,
    scroll: gpui::ScrollHandle,
    _events: [Subscription; 2],
}

fn picked(values: &Map<String, Value>, many: &Many) -> Vec<String> {
    values.get(&many.id).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// Whether a pick is found by what's typed: its name, or its computer.
fn found(choice: &Choice, query: &str) -> bool {
    std::iter::once(&choice.title).chain(choice.place.as_ref().or(choice.line.as_ref())).any(|words| words.to_lowercase().contains(query))
}

fn face(choice: &Choice, size: gpui::Pixels) -> Option<AnyElement> {
    choice.face.as_ref().map(|face| crate::bot_face::bot_face(&face.bot, &face.look, size))
}

impl FormSheet {
    fn many(&self) -> Option<Many> {
        self.form.fields.iter().find_map(|field| field.many.clone())
    }

    /// The picks a field offers now, on one that opened with others or with none (its bots heard of
    /// since): what's picked stays, listed or not, and the box says it where one can't be.
    pub(super) fn picks_read(field: &mut Field, fresh: &Many, values: &Map<String, Value>) {
        let picked = picked(values, fresh);
        let mut now = fresh.clone();
        if let Some(was) = &field.many {
            now.value.clone_from(&was.value);
            now.choices.extend(was.choices.iter().filter(|choice| picked.contains(&choice.id) && fresh.choices.iter().all(|each| each.id != choice.id)).cloned());
        }
        field.many = Some(now);
    }

    /// The picks' search typed into (for tests and shots).
    pub fn search_picks(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.picks_search(cx).update(cx, |search, cx| search.set_text(text, cx));
    }

    fn picks_found(&self, many: &Many, cx: &App) -> Vec<Choice> {
        let query = self.picks.as_ref().map(|picks| picks.search.read(cx).text().trim().to_lowercase()).unwrap_or_default();
        many.choices.iter().filter(|choice| found(choice, &query)).cloned().collect()
    }

    fn picks_search(&mut self, cx: &mut Context<Self>) -> Entity<TextField> {
        if let Some(picks) = &self.picks {
            return picks.search.clone();
        }
        let search = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Search bots and computers…"));
        let events = cx.subscribe(&search, |this, search, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Changed => {
                if let Some(picks) = &mut this.picks {
                    picks.at = (!search.read(cx).text().trim().is_empty()).then_some(0);
                    picks.scroll.scroll_to_item(0);
                }
                cx.notify();
            }
            // Return picks the row it's on, or lets it go; the sheet is saved by its own button.
            TextFieldEvent::Submit(_) => {
                let Some(many) = this.many() else { return };
                let at = this.picks.as_ref().and_then(|picks| picks.at);
                if let Some(choice) = at.and_then(|at| this.picks_found(&many, cx).get(at).cloned()) {
                    this.toggle_many(&many.id, &choice.id, cx);
                }
            }
            TextFieldEvent::Cancel if search.read(cx).text().is_empty() => this.cancel(cx),
            TextFieldEvent::Cancel => search.update(cx, |search, cx| search.set_text("", cx)),
        });
        // ↑ and ↓ walk the rows, around their ends.
        let walks = cx.subscribe(&search, |this, _, edge: &PastEdge, cx| {
            let count = this.many().map_or(0, |many| this.picks_found(&many, cx).len());
            let Some(picks) = this.picks.as_mut().filter(|_| count > 0) else { return };
            let next = match edge {
                PastEdge::Down => picks.at.map_or(0, |at| (at + 1) % count),
                PastEdge::Up => (picks.at.unwrap_or(0) + count - 1) % count,
            };
            picks.at = Some(next);
            picks.scroll.scroll_to_item(next);
            cx.notify();
        });
        self.picks = Some(Picks { search: search.clone(), at: None, scroll: gpui::ScrollHandle::new(), _events: [events, walks] });
        search
    }

    /// The picks under a choice that's on the one they're for.
    pub(super) fn picks(&mut self, many: &Many, values: &Map<String, Value>, disabled: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let picked = picked(values, many);
        let id = many.id.clone();
        let drawn = if many.choices.len() > FEW { self.picks_list(many, &picked, disabled, cx) } else {
            div()
                .flex()
                .flex_wrap()
                .gap(space::S2)
                .children(many.choices.iter().map(|choice| {
                    let on = picked.contains(&choice.id);
                    let (list, pick) = (many.id.clone(), choice.id.clone());
                    Button::new(SharedString::from(format!("settings-form-{list}-{pick}")), choice.title.clone())
                        .outlined()
                        .pill()
                        .when_some(face(choice, px(20.)), |button, face| button.leading(face))
                        .when_some(choice.line.clone(), |button, line| button.detail(line).detail_selector(format!("settings-form-{list}-{pick}-line")))
                        .selected(on)
                        .when(on, |button| button.icon_after(IconName::Check).icon_color(c.accent))
                        .disabled(disabled)
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_many(&list, &pick, cx)))
                }))
                .into_any_element()
        };
        div()
            .debug_selector(move || format!("settings-form-{id}-picks"))
            .pt(space::S2)
            .flex()
            .flex_col()
            .gap(space::S2)
            .child(drawn)
            .when_some(many.line.clone(), |d, line| {
                d.child(div().debug_selector(|| "settings-form-picks-missing".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(line))
            })
            .into_any_element()
    }

    fn picks_list(&mut self, many: &Many, picked: &[String], disabled: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let search = self.picks_search(cx);
        let shown = self.picks_found(many, cx);
        let picks = self.picks.as_ref().expect("made with its search");
        let items = shown.iter().enumerate().map(|(at, choice)| {
            let (list, pick) = (many.id.clone(), choice.id.clone());
            PickerItem::new(format!("settings-form-{list}-{pick}"), choice.title.clone())
                .when_some(face(choice, px(20.)), |item, face| item.leading(face))
                .when_some(choice.place.clone().or_else(|| choice.line.clone()), |item, place| item.detail(place))
                .checked(picked.contains(&choice.id))
                .highlighted(picks.at == Some(at))
                .when(!disabled, |item| item.on_click(cx.listener(move |this, _, _, cx| this.toggle_many(&list, &pick, cx))))
        }).collect::<Vec<_>>();
        // Who's picked, whatever is searched for or scrolled away.
        let names = many.choices.iter().filter(|choice| picked.contains(&choice.id)).map(|choice| match &choice.line {
            Some(line) if many.choices.iter().any(|other| other.id != choice.id && other.title == choice.title) => format!("{} ({line})", choice.title),
            _ => choice.title.clone(),
        }).collect::<Vec<_>>();
        let list = PickerList::new("settings-form-picks")
            .inline()
            .w_full()
            .max_height(px(170.))
            .track_scroll(&picks.scroll)
            .items(items)
            .search(SearchField::new("settings-form-picks-search", &search));
        div()
            .flex()
            .flex_col()
            .gap(space::S2)
            .child(if shown.is_empty() { list.empty("No matches") } else { list })
            .when(!names.is_empty(), |d| {
                d.child(div().debug_selector(|| "settings-form-picks-picked".into()).line_clamp(2).text_ui(TypeSize::Small).text_color(c.text).child(format!("Picked: {}", names.join(", "))))
            })
            .into_any_element()
    }
}
