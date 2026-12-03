//! Your own password prompts in the browser panel (docs/architecture/vault-08.md, "Browser panel:
//! your own password prompts"): "Save this password?" after you sign in by hand, and "Use a saved
//! password?" on a sign-in form, as a bubble under the address bar's right end. The box offers each
//! on this view's own socket; this draws it and sends your answer. No password is in either.

use gpui::{App, Context, InteractiveElement as _, IntoElement, ParentElement, SharedString, Styled, div, prelude::FluentBuilder as _, px};
use kuvo_box::browser_view::{Command, PasswordPrompt, PromptAsks};
use kuvo_ui::small::Checkbox;
use kuvo_ui::{ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TypeSize, theme::{radius, space}};

use super::BrowserView;

/// One prompt as it's drawn: what you picked, and the answer on its way.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Shown {
    pub prompt: PasswordPrompt,
    /// "Only on <computer>" ticked (a save).
    pub only_here: bool,
    /// The answer sent (its id), until the box replies.
    pub sending: Option<u64>,
    /// The box's refusal of the last answer, in its words: the prompt is spent then (the box
    /// takes an answer once), so only Close is left beside it.
    pub refused: Option<String>,
}

impl BrowserView {
    /// A prompt came: it takes the place of an older one of its kind for the same page.
    pub(crate) fn took_prompt(&mut self, prompt: PasswordPrompt) {
        let save = matches!(prompt.asks, PromptAsks::Save { .. });
        self.prompts.retain(|shown| shown.prompt.target_id != prompt.target_id || matches!(shown.prompt.asks, PromptAsks::Save { .. }) != save);
        self.prompts.push(Shown { prompt, only_here: false, sending: None, refused: None });
    }

    /// The box closed a prompt. One whose answer is on its way stays until that answer comes (the
    /// box closes it before it replies), and one that says a refusal stays until it's read.
    pub(crate) fn prompt_closed(&mut self, target_id: &str, id: &str) {
        self.prompts.retain(|shown| !(shown.prompt.target_id == target_id && shown.prompt.id == id) || shown.sending.is_some() || shown.refused.is_some());
    }

    /// Close, under a refusal: it goes, nothing sent.
    pub fn close_prompt(&mut self, prompt: &str, cx: &mut Context<Self>) {
        self.prompts.retain(|shown| shown.prompt.id != prompt);
        cx.notify();
    }

    /// The box answered one of the prompts' answers: done, it goes; refused, it says why.
    pub(crate) fn prompt_answered(&mut self, id: u64, refused: Option<String>) {
        let Some(at) = self.prompts.iter().position(|shown| shown.sending == Some(id)) else { return };
        match refused {
            None => {
                self.prompts.remove(at);
            }
            Some(why) => {
                let shown = &mut self.prompts[at];
                shown.sending = None;
                shown.refused = Some(why);
            }
        }
    }

    /// The prompt for the page shown now (the newest).
    pub fn shown_prompt(&self) -> Option<&PasswordPrompt> {
        self.current_prompt().map(|shown| &shown.prompt)
    }

    fn current_prompt(&self) -> Option<&Shown> {
        let page = self.page()?.target_id.clone();
        self.prompts.iter().rev().find(|shown| shown.prompt.target_id == page)
    }

    fn answer_prompt(&mut self, id: &str, command: impl FnOnce(&PasswordPrompt, bool) -> Command, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.as_ref() else { return };
        let Some(shown) = self.prompts.iter_mut().find(|shown| shown.prompt.id == id) else { return };
        if shown.sending.is_some() || shown.refused.is_some() {
            return;
        }
        let command = command(&shown.prompt, shown.only_here);
        shown.refused = None;
        match connection.ask(&command) {
            Ok(asked) => shown.sending = Some(asked),
            Err(error) => shown.refused = Some(error.to_string()),
        }
        cx.notify();
    }

    /// Fills the saved sign-in `item` into the page's form (it isn't submitted).
    pub fn use_saved(&mut self, prompt: &str, item: &str, cx: &mut Context<Self>) {
        let item = item.to_owned();
        self.answer_prompt(prompt, |prompt, _| {
            let changed = match &prompt.asks {
                PromptAsks::Use(items) => items.iter().find(|each| each.id == item).map(|each| each.changed.clone()).unwrap_or_default(),
                PromptAsks::Save { .. } => serde_json::Value::Null,
            };
            Command::PasswordUse { target_id: prompt.target_id.clone(), prompt_id: prompt.id.clone(), item_id: item, changed }
        }, cx);
    }

    /// Saves what you typed into your vault: your consent, sent only from Save.
    pub fn save_password(&mut self, prompt: &str, cx: &mut Context<Self>) {
        self.answer_prompt(prompt, |prompt, only_here| Command::PasswordSave { target_id: prompt.target_id.clone(), prompt_id: prompt.id.clone(), name: None, only_here }, cx);
    }

    /// Not Now: closes it, filling and saving nothing.
    pub fn dismiss_prompt(&mut self, prompt: &str, cx: &mut Context<Self>) {
        self.answer_prompt(prompt, |prompt, _| Command::PasswordDismiss { target_id: prompt.target_id.clone(), prompt_id: prompt.id.clone() }, cx);
        // (Gone at once: the box closes it either way.)
        self.prompts.retain(|shown| shown.prompt.id != prompt);
        cx.notify();
    }

    pub fn set_prompt_only_here(&mut self, prompt: &str, on: bool, cx: &mut Context<Self>) {
        if let Some(shown) = self.prompts.iter_mut().find(|shown| shown.prompt.id == prompt) {
            shown.only_here = on;
            cx.notify();
        }
    }

    /// The bubble for the page shown now, if it has a prompt.
    pub(crate) fn prompt_bubble(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let shown = self.current_prompt()?.clone();
        Some(div().absolute().top(space::S2).right(space::S3).child(bubble(&shown, cx)).into_any_element())
    }
}

fn site_mark(cx: &App) -> impl IntoElement {
    let c = cx.theme().colors.clone();
    div().flex_none().size(px(28.)).rounded(radius::NAV).bg(c.element).flex().items_center().justify_center().child(Icon::new(IconName::Shield).size(IconSize::Medium).color(c.icon))
}

fn heading(title: &'static str, line: String, cx: &App) -> impl IntoElement {
    let c = cx.theme().colors.clone();
    div()
        .flex()
        .gap(space::S3)
        .items_start()
        .child(site_mark(cx))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .min_w_0()
                .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(title))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(SharedString::from(line))),
        )
}

fn bubble(shown: &Shown, cx: &mut Context<BrowserView>) -> impl IntoElement {
    let theme = cx.theme();
    let c = theme.colors.clone();
    let id = shown.prompt.id.clone();
    let busy = shown.sending.is_some();
    let quiet = |words: SharedString| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(words);
    let card = div()
        .id("browser-password-prompt")
        .debug_selector(|| "browser-password-prompt".into())
        .occlude()
        .w(px(340.))
        .flex()
        .flex_col()
        .gap(space::S3)
        .p(space::S4)
        .rounded(radius::POPOVER)
        .bg(c.elevated)
        .border_1()
        .border_color(c.border)
        .shadow(theme.elevated_shadow());
    // Refused: the box's words, and Close (the box takes an answer once).
    if let Some(why) = shown.refused.clone() {
        let title = if matches!(shown.prompt.asks, PromptAsks::Save { .. }) { "Save this password?" } else { "Use a saved password?" };
        return card
            .child(heading(title, shown.prompt.site.clone(), cx))
            .child(kuvo_ui::Notice::said("browser-password-refused", kuvo_ui::Tone::Error, why))
            .child(div().flex().justify_end().child(Button::new("browser-password-close", "Close").size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.close_prompt(&id, cx)))));
    }
    let card = match &shown.prompt.asks {
        PromptAsks::Save { username, computer } => {
            let line = match username {
                Some(username) => format!("{username} on {}", shown.prompt.site),
                None => format!("For {}", shown.prompt.site),
            };
            let only = match computer {
                Some(computer) => format!("Only on {computer}, where this browser runs"),
                None => "Only on the computer this browser runs on".to_owned(),
            };
            let (save_id, dismiss_id, tick_id) = (id.clone(), id.clone(), id.clone());
            card.child(heading("Save this password?", line, cx))
                .child(quiet("It goes in your vault, so you and your bots can sign in here again. Bots never see it: Kuvo fills it in.".into()))
                .child(Checkbox::new("browser-password-only-here", shown.only_here).label(only).disabled(busy).on_change({
                    let view = cx.entity();
                    move |on, _, cx| view.update(cx, |view, cx| view.set_prompt_only_here(&tick_id, on, cx))
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(space::S2)
                        .child(Button::new("browser-password-not-now", "Not Now").size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.dismiss_prompt(&dismiss_id, cx))))
                        .child(Button::new("browser-password-save", "Save").primary().size(ButtonSize::Small).disabled(busy).on_click(cx.listener(move |this, _, _, cx| this.save_password(&save_id, cx)))),
                )
        }
        PromptAsks::Use(items) => {
            let mut list = div().flex().flex_col().rounded(radius::NAV).border_1().border_color(c.border);
            for (ix, item) in items.iter().enumerate() {
                let (prompt, item_id) = (id.clone(), item.id.clone());
                list = list.child(
                    div()
                        .px(space::S3)
                        .py(space::S2)
                        .flex()
                        .items_center()
                        .gap(space::S2)
                        .when(ix > 0, |row| row.border_t_1().border_color(c.border))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).truncate().child(SharedString::from(item.name.clone())))
                                .children(item.username.clone().map(|username| div().text_ui(TypeSize::Caption).text_color(c.text_muted).truncate().child(SharedString::from(username)))),
                        )
                        .child(Button::new(SharedString::from(format!("browser-password-fill-{ix}")), "Fill").size(ButtonSize::Small).disabled(busy).on_click(cx.listener(move |this, _, _, cx| this.use_saved(&prompt, &item_id, cx)))),
                );
            }
            let dismiss_id = id.clone();
            card.child(heading("Use a saved password?", format!("From your vault, for {}", shown.prompt.site), cx))
                .child(list)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::S2)
                        .child(div().flex_1().min_w_0().child(quiet("Kuvo fills it in; you sign in on the page.".into())))
                        .child(Button::new("browser-password-not-now", "Not Now").ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.dismiss_prompt(&dismiss_id, cx)))),
                )
        }
    };
    card
}
