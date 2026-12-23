//! Adding what Kuvo doesn't know: a service by its address, or a command. It's filled in right
//! under the field it was pasted in: what runs or where it goes, on which computer, the key it
//! asks for, and the rarer settings folded away.

use kuvo_box::marketplace::look::{Kind, Look};
use kuvo_ui::code_block::CodeBlock;

use super::home::{MarketEvent, TILE_LARGE, added};
use super::pages::notice;
use super::*;

/// The key's field: as wide as a key needs, not the page.
const FIELD: f32 = 420.;

impl MarketplaceView {
    /// The form's state for what the field led to, read by the box at once: its name, whether
    /// that's taken, and whether the address takes a key.
    pub(super) fn begin_add(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        // (The keyboard stays where it is; Return there adds.)
        self.new_add(AddWords::default(), window, cx);
        self.type_add(text, cx);
    }

    /// A service or a command from the field, whole: its head with Add, and what adding it takes.
    pub(super) fn add_in_place(&mut self, look: &Look, done: Option<&str>, cx: &mut Context<Self>) -> AnyElement {
        let command = look.kind == Kind::Command;
        let tile = self.picture_tile(TILE_LARGE, None, false, Some(if command { "terminal" } else { "globe" }), None, cx);
        if let Some(title) = done {
            let draft = try_words(title, false);
            let actions = vec![
                added("market-found-added".into(), if command { "Running".into() } else { "Added".into() }, cx),
                Button::new("market-found-try", "Try It").primary().on_click(cx.listener(move |_, _, _, cx| cx.emit(MarketEvent::Draft(draft.clone())))).into_any_element(),
            ];
            return self.found_head(tile, title.to_owned(), look.line.clone(), actions, cx);
        }
        let Some(Sheet::Add(sheet)) = &self.sheet else { return self.found_head(tile, look.title.clone(), look.line.clone(), Vec::new(), cx) };
        let c = cx.theme().colors.clone();
        let (name, name_taken, problem) = (sheet.name.clone(), sheet.name_taken, sheet.check_problem.clone());
        let (keyed, needs_key, missing) = (sheet.host.is_some(), sheet.needs_key, sheet.missing_key(cx));
        let title = Some(name.read(cx).text().trim().to_owned()).filter(|name| !name.is_empty()).unwrap_or_else(|| look.title.clone());
        let submit = if command { "Run and Add" } else { "Add" };
        let add = Button::new("market-add-submit", submit)
            .primary()
            .in_place()
            .loading(self.working)
            .disabled(name_taken || missing || problem.is_some())
            .on_click(cx.listener(|this, _, window, cx| this.add_integration(window, cx)))
            .into_any_element();
        let mut out = vec![self.found_head(tile, title, look.line.clone(), vec![add], cx)];
        if let Some(problem) = self.sheet_problem.clone().or(problem) {
            out.push(notice("market-add-problem", Tone::Error, problem).into_any_element());
        }
        let mut facts = vec![Divider::horizontal().into_any_element()];
        if command {
            let runs = div()
                .flex()
                .flex_col()
                .gap(space::S1)
                .child(div().debug_selector(|| "market-found-runs".into()).child(CodeBlock::new("market-found-runs", look.command.clone().unwrap_or_default()).compact().wrap(true)))
                .children(look.note.clone().map(|note| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(note)));
            facts.push(self.fact("Runs".into(), runs.into_any_element(), cx));
            let runs_on = self.runs_on(cx);
            facts.push(self.fact("Runs on".into(), runs_on, cx));
        }
        // (Its name is the page's title: it's a field only where another has to be given.)
        if name_taken || self.renaming_added(cx) {
            let under = name_taken.then(|| self.taken_words(cx));
            let field = div().max_w(px(FIELD)).flex().flex_col().gap(space::S1).child(self.input("market-add-name".into(), &name, false, cx)).children(under);
            facts.push(self.fact("Name".into(), field.into_any_element(), cx));
        }
        if keyed {
            let key = self.key_part(needs_key, cx);
            facts.push(self.fact("Key".into(), key, cx));
        }
        out.push(div().flex().flex_col().children(facts).into_any_element());
        out.extend(self.header_part(cx));
        out.push(self.advanced_part(command, cx));
        div().debug_selector(|| "market-add-form".into()).flex().flex_col().gap(space::S4).children(out).into_any_element()
    }

    pub(super) fn taken_words(&self, cx: &App) -> AnyElement {
        div().debug_selector(|| "market-add-name-taken".into()).text_ui(TypeSize::Caption).text_color(cx.theme().colors.warning_text).child("You have one with this name. Give this one another.").into_any_element()
    }

    /// A name typed over the one suggested stays in its field, or it would close under the typing.
    fn renaming_added(&self, cx: &App) -> bool {
        matches!(&self.sheet, Some(Sheet::Add(sheet)) if !sheet.suggested.is_empty() && sheet.name.read(cx).text().trim() != sheet.suggested)
    }

    /// The computers a command can run on: this one until another is picked. One is just named.
    pub(super) fn runs_on(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let computers = self.computers();
        let picked = match &self.sheet {
            Some(Sheet::Add(sheet)) => sheet.computer.clone(),
            _ => None,
        }
        .or_else(|| computers.iter().find(|each| each.here).map(|each| each.key.clone()));
        if let [one] = computers.as_slice() {
            return div().child(one.name.clone()).into_any_element();
        }
        let choices = computers.into_iter().map(|each| {
            let on = Some(&each.key) == picked.as_ref();
            // (Off, or on a Kuvo that can't take one from here: said, not just greyed.)
            let can = each.available && (each.here || each.integrations);
            let why = (!can).then(|| if each.available { "needs an update" } else { "is off" });
            let key = each.key.clone();
            div()
                .id(SharedString::from(format!("market-runs-on-{}", slug(&each.key))))
                .debug_selector({
                    let key = slug(&each.key);
                    move || format!("market-runs-on-{key}")
                })
                .flex()
                .items_center()
                .gap(space::S2)
                .child(kuvo_ui::option_card::radio(on, c.accent, cx))
                .child(div().text_color(if can { c.text } else { c.text_faint }).child(each.name.clone()))
                .children(why.map(|why| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(why)))
                .when(can, |row| row.cursor_pointer().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick_computer(key.clone(), cx))))
                .into_any_element()
        });
        div().flex().flex_wrap().gap_x(space::S5).gap_y(space::S2).children(choices).into_any_element()
    }

    /// The key a service takes: pasted here, or one the Vault has for it.
    pub(super) fn key_part(&mut self, needs: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(Sheet::Add(sheet)) = &self.sheet else { return div().into_any_element() };
        let c = cx.theme().colors.clone();
        let (key, key_name, chosen, suggestion) = (sheet.key.clone(), sheet.key_name.clone(), sheet.chosen.clone(), sheet.suggestion.clone());
        let pasted = !key.read(cx).text().is_empty();
        let note = |words: &'static str| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(words);
        let mut part = div().max_w(px(FIELD)).flex().flex_col().gap(space::S1);
        if let Some(item) = chosen {
            let other = Button::new("market-key-clear", "Paste Another").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, window, cx| this.paste_another_key(window, cx)));
            part = part.child(div().flex().items_center().justify_between().gap(space::S2).child(div().min_w_0().truncate().child(format!("“{}” from your Vault", item.name))).child(other));
            if item.shared {
                part = part.child(note("Bots can read this one in their commands. Paste a key only this service gets."));
            }
            return part.into_any_element();
        }
        part = part.child(self.input("market-api-key".into(), &key, false, cx));
        if pasted {
            return part.child(note("Kept in your Vault as")).child(self.input("market-key-name".into(), &key_name, false, cx)).into_any_element();
        }
        if needs {
            part = part.child(note("This service needs a key. Kuvo keeps it in your Vault.").debug_selector(|| "market-key-needed".into()));
        } else {
            part = part.child(note("Only if the service gave you one. Kuvo keeps it in your Vault."));
        }
        if let Some(item) = suggestion {
            let has = Button::new("market-key-use", format!("Use “{}” From Your Vault", item.name)).ghost().hanging().icon(IconName::Key).size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| {
                if let Some(Sheet::Add(sheet)) = &mut this.sheet {
                    sheet.saving = None;
                    sheet.chosen = sheet.suggestion.clone();
                    this.working = false;
                    this.sheet_problem = None;
                    cx.notify();
                }
            }));
            part = part.child(div().flex().child(has));
        }
        part.into_any_element()
    }

    fn paste_another_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::Add(sheet)) = &mut self.sheet else { return };
        sheet.saving = None;
        sheet.clear_key(cx);
        window.focus(&sheet.key.read(cx).focus_handle(cx), cx);
        self.working = false;
        self.sheet_problem = None;
        cx.notify();
    }

    /// Both usual places for a key were refused: the header this service wants it in.
    pub(super) fn header_part(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::Add(sheet)) = self.sheet.as_ref().filter(|sheet| matches!(sheet, Sheet::Add(sheet) if sheet.custom_header)) else { return None };
        let (header, why, pairs) = (sheet.header.clone(), sheet.header_problem.clone(), sheet.pairs.clone());
        let rows = self.pair_rows(&pairs, cx);
        Some(
            div()
                .debug_selector(|| "market-key-header-needed".into())
                .flex()
                .flex_col()
                .gap(space::S3)
                .children(why.map(|why| notice("market-key-refused", Tone::Error, why)))
                .child(div().max_w(px(FIELD)).flex().flex_col().gap(space::S1).child(self.label("Header name".into(), cx)).child(self.input("market-key-header".into(), &header, true, cx)))
                .children(rows)
                .child(div().flex().child(Button::new("market-key-add-header", "Add Another Header").ghost().hanging().size(ButtonSize::Small).icon(IconName::Plus).on_click(cx.listener(|this, _, window, cx| this.add_pair(window, cx)))))
                .into_any_element(),
        )
    }

    /// What few need: a command's variables or an address's headers, and Code Mode.
    pub(super) fn advanced_part(&mut self, command: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(Sheet::Add(sheet)) = &self.sheet else { return div().into_any_element() };
        // (A key says itself where it goes: headers only beside one the service wants somewhere else, or your own.)
        let keyed = sheet.host.is_some() && sheet.pairs.is_empty() && (sheet.chosen.is_some() || !sheet.key.read(cx).text().is_empty());
        let (open, pairs, codemode, own_header) = (sheet.advanced, sheet.pairs.clone(), sheet.codemode, sheet.custom_header || keyed);
        let c = cx.theme().colors.clone();
        // (What folds has its chevron after its words.)
        let toggle = div()
            .id("market-add-advanced")
            .debug_selector(|| "market-add-advanced".into())
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(space::S1)
            .text_ui(TypeSize::Small)
            .text_color(c.text_muted)
            .hover(|s| s.text_color(c.text))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(Sheet::Add(sheet)) = &mut this.sheet {
                    sheet.advanced = !sheet.advanced;
                    cx.notify();
                }
            }))
            .child("Advanced")
            .child(kuvo_ui::Disclosure::new(open).vertical());
        let mut part = div().flex().flex_col().gap(space::S3).child(div().flex().child(toggle));
        if !open {
            return part.into_any_element();
        }
        if !own_header {
            let (label, add) = if command { ("Environment variables", "Add a Variable") } else { ("Headers", "Add a Header") };
            let rows = self.pair_rows(&pairs, cx);
            part = part.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S1_5)
                    .child(self.label(label.into(), cx))
                    .children(rows)
                    .child(div().flex().child(Button::new("market-add-pair-add", add).ghost().hanging().size(ButtonSize::Small).icon(IconName::Plus).on_click(cx.listener(|this, _, window, cx| this.add_pair(window, cx))))),
            );
        }
        let view = cx.entity().downgrade();
        let switch = Switch::new("market-add-codemode", codemode).on_change(move |on, _, cx| {
            view.update(cx, |this, cx| {
                if let Some(Sheet::Add(sheet)) = &mut this.sheet {
                    sheet.codemode = on;
                    cx.notify();
                }
            })
            .ok();
        });
        part.child(ListRow::new("market-add-codemode-row", "Code Mode").spacing(RowSpacing::Dense).description("Best for integrations with many tools.").end_slot(switch)).into_any_element()
    }
}
