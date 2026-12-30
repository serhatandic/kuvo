//! The page's zoom, in the address field's end: how large it's shown now, and the menu that changes
//! it. The box zooms the page itself and keeps what's chosen for its site; this asks and shows.

use gpui::{KeyBinding, actions};
use kuvo_box::browser_view::{ZOOM, Zoom};
use kuvo_ui::menu::MenuItem;

use super::*;

actions!(browser, [ZoomIn, ZoomOut, ActualSize]);

pub(super) const CONTEXT: &str = "Browser";

pub(crate) fn bind_keys(cx: &mut App) {
    let browser = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("cmd-=", ZoomIn, browser),
        KeyBinding::new("cmd-+", ZoomIn, browser),
        KeyBinding::new("cmd--", ZoomOut, browser),
        KeyBinding::new("cmd-0", ActualSize, browser),
    ]);
}

impl BrowserView {
    /// The page's zoom in percent, and whether it was chosen: nothing until its box has said how the
    /// page is shown here, or where that box doesn't zoom.
    pub fn zoom(&self) -> Option<(u32, bool)> {
        let page = self.page()?;
        let shown = matches!(&self.told, Told::Viewing { target_id, .. } if *target_id == page.target_id) && self.telling.is_none();
        if !self.client.advertises(ZOOM) {
            return None;
        }
        match self.viewports.get(&page.target_id) {
            Some(viewport) => Some((viewport.percent.unwrap_or(100), viewport.chosen)),
            None => shown.then_some((100, false)),
        }
    }

    pub(super) fn zoom_to(&mut self, to: Zoom, cx: &mut Context<Self>) {
        let (Some(connection), Some(page)) = (self.connection.clone(), self.page().filter(|_| self.zoom().is_some())) else { return };
        self.zooming = connection.ask(&Command::Zoom { target_id: page.target_id.clone(), to }).ok();
        self.refused = None;
        cx.notify();
    }

    /// The zoom's keys, while the page or its address has the keyboard.
    pub(super) fn zoom_keys(&self, root: gpui::Stateful<gpui::Div>, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        // (Left alone where there's nothing to zoom: ⌘0 is the sidebar's then.)
        if self.zoom().is_none() {
            return root;
        }
        root.key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom_to(Zoom::In, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom_to(Zoom::Out, cx)))
            .on_action(cx.listener(|this, _: &ActualSize, _, cx| this.zoom_to(Zoom::Actual, cx)))
    }

    pub(super) fn zoom_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (percent, _) = self.zoom()?;
        let trigger = kuvo_ui::Dropdown::new("browser-zoom", format!("{percent}%")).quiet().muted(true).text_size(TypeSize::Caption).tooltip("Zoom");
        let view = cx.entity();
        let menu =
            PopoverMenu::new("browser-zoom-menu", trigger, move |_, cx| {
                let view = view.clone();
                cx.new(|cx| {
                    let this = view.downgrade();
                    Menu::new(cx).width(px(200.)).follow(&view, BrowserView::zoom, move |zoom| {
                        let entry = |words: &'static str, to: Zoom| {
                            let this = this.clone();
                            MenuEntry::new(words).on_select(move |_, cx| {
                                this.update(cx, |this, cx| this.zoom_to(to, cx)).ok();
                            })
                        };
                        let fitted = zoom.is_some_and(|(_, chosen)| !chosen);
                        vec![
                            MenuItem::Entry(entry("Zoom In", Zoom::In).shortcut("⌘+").stays()),
                            MenuItem::Entry(entry("Zoom Out", Zoom::Out).shortcut("⌘−").stays()),
                            MenuItem::Entry(entry("Actual Size", Zoom::Actual).shortcut("⌘0")),
                            MenuItem::Separator,
                            MenuItem::Entry(entry("Fit to Panel", Zoom::Fit).checked(fitted)),
                        ]
                    }, cx)
                })
            })
            .align_right();
        // (Pressed, it neither puts the keyboard in the address it stands in nor selects it.)
        let place = div().flex_none().on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| {
            this.selects_address = false;
            cx.stop_propagation();
        }));
        Some(crate::shot_points::capture("browser-zoom".into(), place.child(menu)))
    }
}
