use std::{collections::HashSet, rc::Rc};

use kuvo_ui::Raised as _;
use gpui::{AnyElement, App, Context, Focusable as _, InteractiveElement, IntoElement, KeyBinding, ParentElement, StatefulInteractiveElement, Styled, Window, actions, div, prelude::FluentBuilder as _, px};
use kuvo_ui::{ActiveTheme, StyledType, TypeSize, text_field::InlineBlock, theme::{APCA_BODY, APCA_MUTED, ensure_minimum_contrast, radius, space}};

use super::{QueueView, attachments, references};

actions!(queue_editor, [NextField, PreviousField, SelectReference, NextReference, PreviousReference, HideReferences]);

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", NextField, Some("QueueEditor")),
        KeyBinding::new("shift-tab", PreviousField, Some("QueueEditor")),
        KeyBinding::new("enter", SelectReference, Some("QueueReferences > KuvoTextField")),
        KeyBinding::new("down", NextReference, Some("QueueReferences > KuvoTextField")),
        KeyBinding::new("up", PreviousReference, Some("QueueReferences > KuvoTextField")),
        KeyBinding::new("escape", HideReferences, Some("QueueReferences > KuvoTextField")),
    ]);
}

impl QueueView {
    pub(super) fn focus_field(&mut self, description: bool, window: &mut Window, cx: &mut Context<Self>) {
        let field = if description { &self.body } else { &self.title };
        window.focus(&field.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn suggestions(&self, window: &Window, cx: &App) -> Vec<(u64, String)> {
        if self.saving || self.suggestions_dismissed || self.picker.is_some() || !self.body.focus_handle(cx).is_focused(window) {
            return Vec::new();
        }
        let field = self.body.read(cx);
        references::completion(field.text(), field.selection()).map_or_else(Vec::new, |(_, query)| self.suggest_items(query))
    }

    pub(super) fn move_suggestion(&mut self, step: isize, window: &Window, cx: &mut Context<Self>) -> bool {
        let count = self.suggestions(window, cx).len();
        if count == 0 { return false; }
        self.suggestion_at = (self.suggestion_at as isize + step).rem_euclid(count as isize) as usize;
        cx.notify();
        true
    }

    pub(super) fn suggestions_menu(&self, suggestions: Vec<(u64, String)>, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let selected = self.suggestion_at.min(suggestions.len().saturating_sub(1));
        div().mb(space::S2).popover_surface(cx)
            .children(suggestions.into_iter().enumerate().map(|(at, (number, title))| {
                let on = at == selected;
                let row_bg = on.then(|| colors.elevated.blend(colors.hover));
                let number_color = row_bg.map_or(colors.text_muted, |bg| ensure_minimum_contrast(colors.text_muted, bg, APCA_MUTED));
                let title_color = row_bg.map_or(colors.text, |bg| ensure_minimum_contrast(colors.text, bg, APCA_BODY));
                div().id(("reference-choice", at)).debug_selector(move || format!("reference-choice-{number}"))
                    .min_w_0().px(kuvo_ui::popover::ROW_SIDE).py(space::S0_5).flex().items_center().gap(space::S2).rounded(radius::NAV)
                    .cursor_pointer().hover(|d| d.bg(colors.hover)).when(on, |d| d.bg(colors.hover))
                    .on_click(cx.listener(move |this, _, _, cx| this.take_suggestion(number, cx)))
                    .child(div().flex_none().text_ui(TypeSize::Caption).text_color(number_color).child(format!("#{number}")))
                    .child(div().min_w_0().truncate().text_ui(TypeSize::Small).text_color(title_color).child(title))
            })).into_any_element()
    }

    /// The description field's pictures and links, drawn in it; `page` for one written in place on
    /// an item's page (up to the page height), else New Item's.
    pub(super) fn decorate_editor(&mut self, new: bool, suggestions: bool, page: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        // The item behind New Item still draws its own editor.
        let (body, composer) = if page {
            let Some(words) = self.whole().and_then(|whole| self.pages.get(&whole.item.id)) else { return Vec::new() };
            (words.body.clone(), words.composer.clone())
        } else {
            (self.body.clone(), self.body_composer.clone())
        };
        let text = body.read(cx).text().to_owned();
        let mut files = if new { Vec::new() } else { self.whole().map(attachments::kept).unwrap_or_default() };
        files.extend(attachments::drafts(composer.read(cx)));
        let anchors = attachments::anchors(&text, &files);
        let mut referenced = HashSet::new();
        for file in &files { self.load_attachment(file, false, cx); }
        let renderer = self.attachment_cards(cx);
        let cap = if self.enlarged { 520. } else { 410. };
        let can_remove = !self.saving;
        let blocks = anchors.into_iter().map(|(range, url)| {
            let file = attachments::resolve(&url, &files).cloned();
            if let Some(file) = &file { referenced.insert(file.key()); }
            let renderer = renderer.clone();
            let measure = renderer.clone();
            let measured_file = file.clone();
            InlineBlock {
                range,
                height: Rc::new(move |width| match &measured_file {
                    Some(file) if file.image => px(measure.image_height(file, f32::from(width), cap) + 8.),
                    Some(_) => px(0.),
                    None => px(34.),
                }),
                draw: Rc::new(move |width, cx| match &file {
                    Some(file) if file.image => renderer.draw(file, f32::from(width), cap, can_remove.then(|| (url.clone(), true)), cx),
                    Some(_) => div().into_any_element(),
                    None => attachments::unavailable(cx),
                }),
            }
        }).collect();
        let extras: Vec<_> = files.iter().filter(|file| {
            if file.image { matches!(file.origin, attachments::Origin::Kept(..)) && !referenced.contains(&file.key()) }
            else { matches!(file.origin, attachments::Origin::Kept(..)) || referenced.contains(&file.key()) }
        }).collect();
        let links = self.field_links(&text, cx);
        let height = f32::from(self.viewport.height);
        // (What the sheet holds besides the editor: its bars, other fields and the room between them.)
        let reserve = if self.enlarged { 318. } else { 271. };
        let reserve = reserve + if suggestions { 170. } else { 0. } + if !extras.is_empty() { 70. } else { 0. }
            + if self.sheet_error.is_some() { 48. } else { 0. };
        let limit = if page { (height - reserve).clamp(120., 520.) } else if self.enlarged { (height - reserve).max(72.) } else { (height - reserve - 32.).clamp(76., 455.) };
        let enlarged = self.enlarged && !page;
        body.update(cx, |field, _| {
            field.set_editor_height(px(if !enlarged && text.is_empty() { limit.min(76.) } else { limit }), enlarged);
            field.set_decorations(text, blocks, links);
        });
        extras.into_iter().map(|file| renderer.draw(file, 220., 100., None, cx)).collect()
    }
}
