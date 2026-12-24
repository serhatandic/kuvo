//! An integration as a page: what it is, the one thing to do next, how it's signed in to and where
//! it runs, and each computer's own sign-in. Signing in happens in place: the browser opens, the
//! page says what it waits for and moves on by itself; a key is pasted right here.

use kuvo_box::marketplace::about::about_app;
use kuvo_box::marketplace::SignInRow;
use kuvo_ui::{CouldntLoad, LoadingRows};

use super::home::{MarketEvent, added, group, row_shape};
use super::pages::notice;
use super::*;

/// The page's own menu, among those open on it.
pub(super) const PAGE_MENU: &str = "page";

/// How the integration stands, for the top of its page.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stands {
    /// Not in the setup.
    Offered,
    /// Here, and someone has to sign in.
    Needs,
    /// Agents can reach it.
    On,
    /// Turned off, everywhere it could be on.
    Off,
    /// Here, and the box says how it is (checked now, a computer it waits for).
    Told,
}

fn stands(item: &MarketItem) -> Stands {
    if !(item.installed || item.added || item.is_local()) {
        return Stands::Offered;
    }
    if item.off.as_ref().is_some_and(|off| off.everywhere) {
        return Stands::Off;
    }
    let ready = matches!(item.connection.as_deref(), Some("ready" | "running"));
    match &item.signed_in {
        Some(signed) if signed.count > 0 => Stands::On,
        Some(signed) if signed.action.is_some() => Stands::Needs,
        None if ready || item.sign_ins.iter().any(|row| row.state == "signed-in") => Stands::On,
        None if item.connection.as_deref() == Some("sign-in") => Stands::Needs,
        _ => Stands::Told,
    }
}

impl MarketplaceView {
    pub(super) fn integration_page(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::App(sheet)) = &self.sheet else { return None };
        let id = sheet.id.clone();
        let (just_added, waiting) = (sheet.checklist.just_added, sheet.sign_in.is_some());
        let details = match &sheet.details {
            Reading::Ready(details) => details.clone(),
            other => {
                let failed = match other {
                    Reading::Failed(why) => Some(why.clone()),
                    _ => None,
                };
                // (Its name and picture are known from its row: the page is itself at once.)
                let about = self.app_item(&id).map(|item| about_app(item, None)).unwrap_or_default();
                let top = self.page_top(&about, true, Vec::new(), cx);
                let body = match failed {
                    Some(why) => CouldntLoad::new("market-page-failed", "Couldn’t open this integration")
                        .then(why)
                        .on_retry(cx.listener(|this, _, window, cx| this.retry_sheet(window, cx)))
                        .retrying(self.working)
                        .like_rows(row_shape())
                        .into_any_element(),
                    None => LoadingRows::new("market-page-loading", "Opening the integration", row_shape()).count(3).into_any_element(),
                };
                return Some(self.page_column("market-app-page", vec![top, body]));
            }
        };
        let about = details.told();
        let stands = stands(&details.item);
        let token = self.token_field(cx);
        let actions = self.integration_actions(&details, stands, cx);
        let mut parts = vec![self.page_top(&about, true, actions, cx)];
        parts.extend(self.rename_field(cx));
        parts.extend(self.page_problem());
        let everywhere = details.item.signed_in.as_ref().is_none_or(|signed| signed.count >= signed.of);
        if stands == Stands::On && just_added && everywhere && !waiting {
            parts.push(notice("market-page-added", Tone::Success, "Every agent can use it from its next message.").into_any_element());
        }
        // (Whether it's here isn't known yet, or something about it is still on its way.)
        if matches!(stands, Stands::Offered | Stands::Told) && details.item.sign_ins.is_empty() && let Some(status) = &details.item.status {
            let tone = match status.tone.as_str() {
                "failed" => Tone::Error,
                "warning" => Tone::Warning,
                _ => Tone::Info,
            };
            parts.push(notice("market-page-status", tone, status.words.clone()).into_any_element());
        }
        // One thing at a time over the facts: what's under way, how it ended, else what it needs.
        match self.sign_in_step(cx) {
            Some(step) => parts.push(step),
            None => {
                parts.extend(about.off.clone().map(|off| notice("market-page-off", Tone::Info, off).into_any_element()));
                parts.extend(about.needs.clone().map(|needs| notice("market-page-needs", Tone::Warning, needs).into_any_element()));
            }
        }
        if details.item.sign_ins.is_empty() {
            parts.extend(self.connect_form(&details, cx));
        } else if let Some(field) = token {
            parts.push(self.token_form(&details.item, &field, cx));
        }
        parts.extend(self.page_facts(&about.facts, cx));
        parts.extend(self.computers_signed_in(&details.item, cx));
        Some(self.page_column("market-app-page", parts))
    }

    /// Connect, Sign In or Try It; how it stands beside it; the rest under More.
    fn integration_actions(&mut self, details: &AppDetails, stands: Stands, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(Sheet::App(sheet)) = &self.sheet else { return Vec::new() };
        let item = &details.item;
        let walking = sheet.checklist.all.as_ref().map(|run| run.title());
        let (waiting, just_added) = (sheet.sign_in.is_some(), sheet.checklist.just_added);
        // (Its token is being typed below: that field has the button.)
        let asked = sheet.checklist.token.is_some();
        let c = cx.theme().colors.clone();
        let mut out = Vec::new();
        if let Some(title) = walking {
            out.push(Button::new("market-signin-all-stop", "Finish Later").on_click(cx.listener(|this, _, window, cx| this.stop_all(window, cx))).into_any_element());
            out.push(Button::new("market-signin-all", title).primary().loading(true).into_any_element());
            return out;
        }
        if waiting && item.sign_ins.is_empty() {
            out.push(Button::new("market-page-cancel", "Cancel").on_click(cx.listener(|this, _, window, cx| this.stop_waiting(window, cx))).into_any_element());
            return out;
        }
        let form = details.form.is_some() && item.sign_ins.is_empty();
        let connect = item.actions.iter().find(|action| action.id == "add" || action.id == "connect").cloned();
        let token = item.pick.as_ref().is_some_and(|pick| pick.field.is_some());
        let several = item.sign_ins.len() > 1;
        let names = self.picked_names();
        let all = item.pick.as_ref().and_then(|pick| pick.button(&names)).or_else(|| item.checklist_action("sign-in-all").map(|action| action.title.clone())).filter(|_| several && !token);
        let nobody = item.pick.is_some() && names.is_empty();
        let only = item.sign_ins.first().filter(|_| !several && !token).and_then(|row| row.actions.iter().find(|action| action.id != "sign-out").map(|action| (row.clone(), action.clone())));
        match stands {
            Stands::Offered => {
                // (Not till it's known that it isn't added already: the page says what it waits for.)
                if let Some(action) = connect.filter(|action| !form && action.enabled) {
                    let label = if details.auth.as_deref() == Some("open") { "Add" } else { "Connect" };
                    out.push(
                        Button::new("market-page-connect", label)
                            .primary()
                            .in_place()
                            .loading(self.working)
                            .on_click(cx.listener(move |this, _, window, cx| this.app_action(&action.id, window, cx)))
                            .into_any_element(),
                    );
                }
            }
            Stands::Needs | Stands::Told | Stands::On | Stands::Off => {
                let turning = sheet.checklist.switching.clone().filter(|switching| switching.at.is_none());
                if let Some(turning) = turning.as_ref().filter(|turning| !turning.on) {
                    out.push(
                        div()
                            .debug_selector(|| "market-page-turning".into())
                            .flex()
                            .items_center()
                            .gap(space::S1_5)
                            .child(kuvo_ui::small::spinner("market-page-turning-spinner", IconSize::Indicator, c.text_muted))
                            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(turning.words()))
                            .into_any_element(),
                    );
                } else if let Some(off) = &item.off {
                    out.push(div().debug_selector(|| "market-page-stands".into()).text_ui(TypeSize::Small).text_color(c.text_faint).child(off.words.clone()).into_any_element());
                } else if stands == Stands::On {
                    if just_added {
                        out.push(added("market-page-just-added".into(), "Connected".into(), cx));
                    } else {
                        let words = item.status.as_ref().map(|status| status.words.clone()).filter(|_| item.signed_in.is_none()).unwrap_or_else(|| if item.is_local() { "Running".into() } else { "Connected".into() });
                        out.push(div().debug_selector(|| "market-page-stands".into()).text_ui(TypeSize::Small).text_color(c.text_faint).child(words).into_any_element());
                    }
                }
                if let Some(title) = all {
                    let button = Button::new("market-signin-all", title.clone());
                    let button = if stands == Stands::On { button } else { button.primary() };
                    out.push(button.disabled(nobody || self.working || waiting).on_click(cx.listener(move |this, _, window, cx| this.sign_in_all(title.clone(), window, cx))).into_any_element());
                } else if let Some((row, action)) = only.filter(|_| stands != Stands::On && !waiting && !asked) {
                    let title = action.title.clone();
                    out.push(Button::new("market-page-sign-in", title).primary().in_place().loading(self.working).disabled(!action.enabled).on_click(cx.listener(move |this, _, window, cx| this.row_action(&row, &action, window, cx))).into_any_element());
                } else if let Some(action) = connect.filter(|_| stands == Stands::Needs && !form && !token && !asked) {
                    out.push(Button::new("market-page-sign-in", "Sign In").primary().in_place().loading(self.working).disabled(!action.enabled).on_click(cx.listener(move |this, _, window, cx| this.app_action(&action.id, window, cx))).into_any_element());
                }
                // (With several computers each row has its own.)
                if stands == Stands::Off && !several && item.checklist_action("turn-on").is_some() {
                    out.push(Button::new("market-page-turn-on", "Turn On").primary().in_place().loading(turning.is_some()).disabled(self.working).on_click(cx.listener(|this, _, window, cx| this.turn(None, true, window, cx))).into_any_element());
                }
                // (Trying it starts a chat here: not where it's off here.)
                if stands == Stands::On && item.connection.as_deref() != Some("off") {
                    let draft = try_words(&item.title, false);
                    out.push(Button::new("market-page-try", "Try It").when(just_added, Button::primary).disabled(turning.is_some()).on_click(cx.listener(move |_, _, _, cx| cx.emit(MarketEvent::Draft(draft.clone())))).into_any_element());
                }
            }
        }
        out.extend(self.integration_more(item, cx));
        out
    }

    fn integration_more(&mut self, item: &MarketItem, cx: &mut Context<Self>) -> Option<AnyElement> {
        let build = self.page_menu(item, cx)?;
        let busy = self.checklist_state().is_some_and(|state| state.switching.is_some());
        let trigger = Button::icon_only("market-page-more-open", IconName::More, "More actions").ghost().quiet().icon_size(IconSize::Nav).disabled(busy);
        let menu = PopoverMenu::button("market-page-more", trigger, build).with_handle(self.menus.entry(PAGE_MENU.into()).or_default().clone());
        Some(div().debug_selector(|| "market-page-more".into()).flex_none().child(menu.align_right()).into_any_element())
    }

    /// What's under More: turning it off or on, its name, signing out, removing it.
    pub(super) fn page_menu(&self, item: &MarketItem, cx: &mut Context<Self>) -> Option<impl Fn(&mut Window, &mut App) -> Entity<Menu> + use<>> {
        let rename = item.checklist_action("rename").is_some();
        let scoped = item.checklist_action("remove").cloned();
        let plain = item.actions.iter().find(|action| action.id == "remove").cloned().filter(|_| scoped.is_none());
        let sign_out = item.actions.iter().find(|action| action.id == "disconnect").cloned().filter(|_| item.sign_ins.is_empty());
        let turn = item.checklist_action("turn-off").or_else(|| item.checklist_action("turn-on")).cloned();
        if turn.is_none() && !rename && scoped.is_none() && plain.is_none() && sign_out.is_none() {
            return None;
        }
        let view = cx.entity().downgrade();
        Some(move |_: &mut Window, cx: &mut App| {
            let entry = |label: &'static str, icon: IconName, does: Rc<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)>| {
                let view = view.clone();
                MenuEntry::new(label).icon(icon).on_select(move |window, cx| {
                    view.update(cx, |this, cx| does(this, window, cx)).ok();
                })
            };
            let mut quiet = Vec::new();
            if let Some(action) = turn.clone() {
                let on = action.id == "turn-on";
                let mut turn = entry(if on { "Turn On" } else { "Turn Off" }, if on { IconName::Bolt } else { IconName::Stop }, Rc::new(move |this, window, cx| this.turn(None, on, window, cx)));
                if let Some(computer) = action.on {
                    turn = turn.detail(computer);
                }
                quiet.push(turn);
            }
            if rename {
                quiet.push(entry("Rename", IconName::Pencil, Rc::new(|this, window, cx| this.start_rename(window, cx))));
            }
            if let Some(action) = sign_out.clone() {
                quiet.push(entry("Sign Out", IconName::Close, Rc::new(move |this, window, cx| if action.confirm.is_some() { this.ask_first(action.clone(), window, cx) } else { this.app_action(&action.id, window, cx) })));
            }
            let remove = match (scoped.clone(), plain.clone()) {
                (Some(action), _) => Some(entry("Remove…", IconName::Trash, Rc::new(move |this, window, cx| this.ask_remove(&action, window, cx)))),
                (_, Some(action)) => Some(entry("Remove…", IconName::Trash, Rc::new(move |this, window, cx| if action.confirm.is_some() { this.ask_first(action.clone(), window, cx) } else { this.app_action(&action.id, window, cx) }))),
                _ => None,
            };
            cx.new(move |cx| {
                let rest = !quiet.is_empty();
                let menu = quiet.into_iter().fold(Menu::new(cx).width(px(220.)), Menu::entry);
                match remove.map(MenuEntry::destructive) {
                    Some(remove) if rest => menu.separator().entry(remove),
                    Some(remove) => menu.entry(remove),
                    None => menu,
                }
            })
        })
    }

    /// The name, while it's being changed.
    fn rename_field(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let field = self.checklist_state()?.rename.clone()?;
        Some(
            div()
                .flex()
                .items_center()
                .gap(space::S2)
                .child(div().w(px(320.)).min_w_0().child(self.input("market-rename-field".into(), &field, false, cx)))
                .child(Button::new("market-rename-save", "Save").primary().in_place().loading(self.working).on_click(cx.listener(|this, _, window, cx| this.save_rename(window, cx))))
                .child(Button::new("market-rename-cancel", "Cancel").ghost().on_click(cx.listener(|this, _, _, cx| this.stop_rename(cx))))
                .into_any_element(),
        )
    }

    /// What the browser is waited on for, the step of going through several computers, or how that
    /// ended.
    fn sign_in_step(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::App(sheet)) = &self.sheet else { return None };
        let state = &sheet.checklist;
        let again = |cx: &mut Context<Self>| Button::new("market-signin-open-again", "Open Again").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.open_again(cx)));
        let spinner = |cx: &mut Context<Self>| kuvo_ui::small::spinner("market-signin-spinner", IconSize::Nav, cx.theme().colors.text_muted);
        if let Some(run) = &state.all {
            let (step, next, page) = (run.step(), run.next(), sheet.sign_in.is_some() && !run.skips());
            let mut note = Notice::inline("market-signin-step", Tone::Info, step.unwrap_or_else(|| "Finish signing in in your browser.".into())).callout().leading(spinner(cx)).detail_opt(next);
            if page {
                note = note.trailing(again(cx));
            }
            return Some(note.into_any_element());
        }
        if let Some((words, all_in)) = state.done.clone() {
            return Some(notice("market-signin-finished", if all_in { Tone::Success } else { Tone::Warning }, words).into_any_element());
        }
        // (With computers listed, the one being signed in says so on its own row.)
        let sign_in = sheet.sign_in.clone().filter(|_| state.signing_on.is_none())?;
        let callback = sheet.callback.clone();
        let link = sign_in.opens.clone();
        let copy = Button::new("market-signin-copy-link", "Copy Link").ghost().size(ButtonSize::Small).on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(link.clone())));
        let mut note = Notice::inline("market-signing-in", Tone::Info, "Finish signing in in your browser.")
            .callout()
            .leading(spinner(cx))
            .detail("This page moves on by itself.")
            .trailing(div().flex().items_center().gap(space::S1).child(again(cx)).child(copy));
        // (A sign-in for another computer finishes with the address the browser here ends on.)
        if !self.client.here() {
            note = note.detail(sign_in.callback_label.clone()).below(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().flex_1().min_w_0().child(self.input("market-field-callback".into(), &callback, true, cx)))
                    .child(Button::new("market-finish-sign-in", sign_in.submit).primary().in_place().loading(self.working).on_click(cx.listener(|this, _, window, cx| this.finish_sign_in(window, cx)))),
            );
        }
        Some(note.into_any_element())
    }

    /// The key or token connecting asks for, with its button beside it, and where to get one.
    fn connect_form(&mut self, details: &AppDetails, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::App(sheet)) = &self.sheet else { return None };
        if sheet.sign_in.is_some() || details.item.connection.as_deref() == Some("ready") || sheet.fields.is_empty() {
            return None;
        }
        let fields = sheet.fields.clone();
        let c = cx.theme().colors.clone();
        let action = details.item.actions.iter().find(|action| action.id == "add" || action.id == "connect").cloned()?;
        let missing = fields.iter().any(|(_, field)| field.read(cx).text().trim().is_empty());
        let last = fields.len() - 1;
        let mut column = div().debug_selector(|| "market-page-form".into()).max_w(px(super::pages::READING)).flex().flex_col().gap(space::S3);
        for (ix, (field, text)) in fields.iter().enumerate() {
            let mut line = div().flex().items_center().gap(space::S2).child(div().flex_1().min_w_0().child(self.input(format!("market-field-{}", field.id), text, field.mono, cx)));
            if ix == last {
                let act = action.id.clone();
                line = line.child(Button::new("market-page-connect", "Connect").primary().in_place().loading(self.working).disabled(missing || !action.enabled).on_click(cx.listener(move |this, _, window, cx| this.app_action(&act, window, cx))));
            }
            column = column.child(div().flex().flex_col().gap(space::S1).child(self.label(field.title.clone(), cx)).child(line).children(field.line.clone().map(|line| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(line))));
        }
        Some(column.child(self.kept_in_vault(details.form.as_ref().and_then(|form| form.help.clone()), cx)).into_any_element())
    }

    /// Where the key goes, and the page that makes one.
    fn kept_in_vault(&self, help: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().colors.text_muted;
        div()
            .flex()
            .items_center()
            .gap(space::S2)
            .child(div().text_ui(TypeSize::Caption).text_color(muted).child("Kept in your Vault."))
            .children(help.map(|help| {
                let site = help.split('/').nth(2).unwrap_or(&help).trim_start_matches("www.").to_owned();
                Button::new("market-token-help", format!("Create One on {site}")).ghost().size(ButtonSize::Small).away().on_click(move |_, _, cx| kuvo_ui::links::open(&help, kuvo_ui::links::Place::Marketplace, cx))
            }))
            .into_any_element()
    }

    /// One token for every computer ticked below: checked with the service before it's kept.
    fn token_form(&mut self, item: &MarketItem, field: &Entity<TextField>, cx: &mut Context<Self>) -> AnyElement {
        let empty = self.token_empty(cx);
        let names = self.picked_names();
        let none = names.is_empty();
        let (title, label) = item.pick.as_ref().map(|pick| (pick.button(&names), pick.field.as_ref().map(|field| field.title.clone()))).unwrap_or_default();
        let (busy, status, problem) = match self.checklist_state() {
            Some(state) => (
                state.checking || state.saving.is_some(),
                if state.checking { item.pick.as_ref().and_then(|pick| pick.checking.clone()) } else { state.saving_words.clone() },
                state.token_problem.clone(),
            ),
            None => (false, None, None),
        };
        let muted = cx.theme().colors.text_muted;
        let help = match &self.sheet {
            Some(Sheet::App(AppSheet { details: Reading::Ready(details), .. })) => details.form.as_ref().and_then(|form| form.help.clone()),
            _ => None,
        };
        let under = match (status.filter(|_| busy), problem) {
            (Some(words), _) => div().debug_selector(|| "market-token-status".into()).text_ui(TypeSize::Caption).text_color(muted).child(words).into_any_element(),
            (_, Some(problem)) => notice("market-token-problem", Tone::Error, problem).into_any_element(),
            _ => self.kept_in_vault(help, cx),
        };
        div()
            .debug_selector(|| "market-page-form".into())
            .max_w(px(super::pages::READING))
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(self.label(label.unwrap_or_else(|| "Token".into()), cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().flex_1().min_w_0().child(self.input("market-token-field".into(), field, true, cx)))
                    .child(Button::new("market-token-save", title.unwrap_or_else(|| "Connect".into())).primary().in_place().loading(busy).disabled(empty || none || (self.working && !busy)).on_click(cx.listener(|this, _, window, cx| this.save_token(window, cx)))),
            )
            .child(under)
            .into_any_element()
    }

    /// Each computer signs in on its own: where each stands, and what can be done there. With one
    /// computer the top of the page says all of it, till something's under way there.
    fn computers_signed_in(&mut self, item: &MarketItem, cx: &mut Context<Self>) -> Option<AnyElement> {
        let rows: Vec<SignInRow> = item.sign_ins.clone();
        let quiet = rows.len() == 1 && rows.iter().all(|row| matches!(row.state.as_str(), "not-signed-in" | "off"));
        let under_way = self.checklist_state().is_some_and(|state| state.signing_on.is_some() || state.token.is_some());
        if rows.is_empty() || (quiet && !under_way && item.pick.as_ref().is_none_or(|pick| pick.field.is_none())) {
            return None;
        }
        let mut list = Vec::new();
        let mut focused = None;
        for (ix, row) in rows.iter().enumerate() {
            if row.focus {
                focused = Some(list.len());
            }
            list.extend(self.computer_row(row, ix + 1 == rows.len(), cx));
        }
        let reveal = self.checklist_state().map(|state| state.reveal.clone()).filter(|reveal| reveal.get());
        let faint = cx.theme().colors.text_faint;
        let line = item.pick.as_ref().map(|pick| pick.line.clone()).filter(|line| !line.is_empty()).or_else(|| item.signed_in.as_ref().map(|signed| signed.words.clone())).unwrap_or_default();
        let later = item.pick.as_ref().and_then(|pick| pick.later.clone());
        let body = div()
            .flex()
            .flex_col()
            .gap(space::S2)
            .child(super::sign_ins::reveal_row(div().debug_selector(|| "market-signins".into()).flex().flex_col().children(list), focused.zip(reveal), self.sheet_scroll.clone()))
            .children(later.map(|later| div().debug_selector(|| "market-pick-later".into()).text_ui(TypeSize::Caption).text_color(faint).child(later)));
        Some(group("computers", "Your computers", &line, body.into_any_element()))
    }

    /// The browser isn't waited on any more; the page stays, to try again.
    fn stop_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::App(sheet)) = &mut self.sheet else { return };
        let Some(sign_in) = sheet.sign_in.take() else { return };
        let (client, id) = (self.client.clone(), sheet.id.clone());
        self.following = None;
        let cancelled = cx.background_executor().spawn(async move { client.cancel_marketplace_sign_in(&id, &sign_in.attempt) });
        // (It was added as the sign-in began: read again, the page offers Sign In.)
        cx.spawn(async move |this, cx| {
            cancelled.await.ok();
            this.update(cx, |this, cx| this.reread_app(cx)).ok();
        })
        .detach();
        window.focus(&self.sheet_focus, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_says_connected_only_once_an_agent_can_reach_it() {
        let item = |json: serde_json::Value| serde_json::from_value::<MarketItem>(json).expect("an integration");
        let new = item(serde_json::json!({ "id": "a", "title": "A", "summary": "" }));
        assert!(stands(&new) == Stands::Offered);
        let asks = item(serde_json::json!({ "id": "a", "title": "A", "summary": "", "installed": true, "connection": "sign-in" }));
        assert!(stands(&asks) == Stands::Needs);
        let checking = item(serde_json::json!({ "id": "a", "title": "A", "summary": "", "installed": true, "connection": "checking" }));
        assert!(stands(&checking) == Stands::Told);
        let some = item(serde_json::json!({ "id": "a", "title": "A", "summary": "", "installed": true, "signedIn": { "count": 1, "of": 3, "action": { "id": "sign-in-all", "title": "Sign In" } } }));
        assert!(stands(&some) == Stands::On, "agents on one computer reach it already");
        let off = |off: serde_json::Value, connection: &str| item(serde_json::json!({ "id": "a", "title": "A", "summary": "", "installed": true, "connection": connection, "off": off, "signIns": [{ "computer": "here", "name": "Studio", "state": "off" }, { "computer": "mini", "name": "mini", "state": "signed-in" }] }));
        assert!(stands(&off(serde_json::json!({ "words": "Off on Studio" }), "off")) == Stands::On, "another computer's agents still reach it");
        assert!(stands(&off(serde_json::json!({ "words": "Off", "everywhere": true }), "off")) == Stands::Off);
    }
}
