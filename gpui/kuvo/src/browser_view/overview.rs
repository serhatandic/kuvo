use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use gpui::{Image, ImageFormat, ObjectFit, StyledImage as _};
use kuvo_box::browser_view::overview as words;
use kuvo_ui::{Button, ButtonSize, CouldntLoad, LoadingLabel, menu::ContextMenuArea, tabs::tab_preview};

#[derive(Clone)]
pub(super) struct Creating {
    pub request: u64,
    pub tab: String,
    /// A local preview's path: it retries as `NewPreviewTab`, never `NewPanelTab`.
    pub preview: Option<String>,
}

#[derive(Default)]
pub(super) struct Overview {
    pub session: Option<String>,
    pub visible: bool,
    pub creating: Option<Creating>,
    pub waiting: Option<(u64, String, String)>,
    pub previews: HashMap<String, (String, Option<Arc<Image>>)>,
}

#[derive(Clone)]
struct Dragged(String, String);

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Button::new("moving-page", self.1.clone())
    }
}

impl BrowserView {
    pub(super) fn showing_tabs(&self) -> bool {
        self.overview.as_ref().is_some_and(|tabs| tabs.visible)
    }

    fn show_tabs(&mut self, cx: &mut Context<Self>) {
        let Some(tabs) = &mut self.overview else {
            return;
        };
        tabs.visible = true;
        tabs.previews.clear();
        self.for_ask = None;
        self.editing = false;
        self.picked = None;
        self.forget_other_pages_picture();
        self.show_address(cx);
        self.tell_view();
        self.request_preview();
        cx.notify();
    }

    pub(super) fn overview_button(&self, cx: &mut Context<Self>) -> Button {
        Button::icon_only("browser-overview-button", IconName::Grid, words::TABS)
            .size(ButtonSize::Small)
            .ghost()
            .tooltip(words::TABS)
            .on_click(cx.listener(|this, _, _, cx| this.show_tabs(cx)))
    }

    /// Both + and a search from the overview wait for their own target. A search
    /// submitted while + is opening uses that same request.
    pub(super) fn create_tab(&mut self) {
        let (Some(tabs), Some(connection)) = (&mut self.overview, &self.connection) else { return };
        if tabs.creating.is_some() {
            return;
        }
        self.for_ask = None;
        let tab = kuvo_box::ids::browser_tab();
        match connection.ask(&Command::NewPanelTab { panel: String::new(), tab: tab.clone() }) {
            Ok(request) => {
                self.refused = None;
                tabs.creating = Some(Creating { request, tab, preview: None });
            }
            Err(_) => {
                self.initial_address = None;
                self.refused = Some(self.cant_be_shown());
            }
        }
    }

    pub fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.create_tab();
        self.editing = false;
        self.show_address(cx);
        window.focus(&self.address.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn request_preview(&mut self) {
        let (Some(tabs), Some(connection)) = (&mut self.overview, &self.connection) else {
            return;
        };
        if !self.shown
            || !tabs.visible
            || tabs.waiting.is_some()
            || tabs.creating.is_some()
            || self.state != BrowserState::Open
        {
            return;
        }
        let Some(page) = self
            .pages
            .pages
            .iter()
            .find(|page| !page.placeholder && !page.loading && !tabs.previews.contains_key(&page.target_id))
        else {
            return;
        };
        let (target_id, url) = (page.target_id.clone(), page.url.clone());
        if let Ok(id) = connection.ask(&Command::Preview {
            target_id: target_id.clone(),
            url: url.clone(),
        }) {
            tabs.waiting = Some((id, target_id, url));
        }
    }

    pub(super) fn preview(&mut self, params: &serde_json::Value) {
        let Some(tabs) = &mut self.overview else {
            return;
        };
        let (Some(id), Some(url)) = (params["targetId"].as_str(), params["url"].as_str()) else {
            return;
        };
        if !tabs.visible || !self.pages.page(id).is_some_and(|page| page.url == url) {
            return;
        }
        let image = params["data"]
            .as_str()
            .and_then(|data| STANDARD.decode(data).ok())
            .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Jpeg, bytes)));
        tabs.previews.insert(id.into(), (url.into(), image));
    }

    fn tab_command(&mut self, command: Command) {
        if let Some(connection) = &self.connection {
            let _ = connection.send(&command);
        }
    }

    pub(super) fn overview_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = self.overview.as_ref().expect("overview");
        let pages = self.pages.pages.iter().filter(|page| !page.placeholder);
        let mut list = div()
            .id("browser-overview")
            .debug_selector(|| "browser-overview".into())
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .p(space::S4);
        for page in pages {
            let target = page.target_id.clone();
            let selector = format!("browser-tab-{target}");
            let group = SharedString::from(selector.clone());
            let tile = match tabs.previews.get(&target) {
                Some((_, Some(image))) => kuvo_ui::picture(image, cx)
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                Some((_, None)) => {
                    CouldntLoad::new(SharedString::from(format!("preview-failed-{target}")), words::FAILED)
                        .tile()
                        .into_any_element()
                }
                None => LoadingLabel::new(SharedString::from(format!("preview-loading-{target}")), words::LOADING)
                    .tile()
                    .into_any_element(),
            };
            let close = target.clone();
            let close = Button::icon_only(
                SharedString::from(format!("close-{target}")),
                IconName::Close,
                words::CLOSE,
            )
            .size(ButtonSize::Small)
            .tooltip(words::CLOSE)
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.tab_command(Command::CloseTab(close.clone()));
            }));
            let name = if page.name() == "about:blank" { "New tab".to_owned() } else { page.name() };
            let caption = Button::new(SharedString::from(format!("caption-{target}")), name.clone())
                .ghost()
                .regular()
                .selected(self.pages.active.as_ref() == Some(&target))
                .full_width()
                .when(page.pinned, |b| b.icon(IconName::Pin));
            let select = target.clone();
            let drop_at = target.clone();
            let body = div()
                .id(group.clone())
                .group(group.clone())
                .debug_selector(move || selector)
                .w_full()
                .mb(space::S5)
                .flex()
                .flex_col()
                .gap(space::S1)
                .cursor_pointer()
                .on_drag(Dragged(target.clone(), name), |drag, _, _, cx| {
                    cx.new(|_| drag.clone())
                })
                .on_drop(cx.listener(move |this, drag: &Dragged, _, _| {
                    this.tab_command(Command::MoveTab {
                        target_id: drag.0.clone(),
                        before: Some(drop_at.clone()),
                    })
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.pick(select.clone(), cx)))
                .child(
                    tab_preview(format!("browser-preview-{target}"), cx)
                        .child(tile)
                        .child(
                            div()
                                .absolute()
                                .top(space::S1)
                                .right(space::S1)
                                .invisible()
                                .group_hover(group.clone(), |s| s.visible())
                                .child(close),
                        ),
                )
                .child(caption);
            let this = cx.entity().downgrade();
            let pinned = page.pinned;
            list = list.child(ContextMenuArea::new(
                SharedString::from(format!("tab-menu-{target}")),
                body,
                move |_, cx| {
                    let pin = target.clone();
                    let close = target.clone();
                    let first = this.clone();
                    let second = this.clone();
                    cx.new(|cx| {
                        Menu::new(cx)
                            .entry(
                                MenuEntry::new(if pinned { words::UNPIN } else { words::PIN }).on_select(
                                    move |_, cx| {
                                        first
                                            .update(cx, |view, _| {
                                                view.tab_command(Command::PinTab {
                                                    target_id: pin.clone(),
                                                    pinned: !pinned,
                                                })
                                            })
                                            .ok();
                                    },
                                ),
                            )
                            .entry(MenuEntry::new(words::CLOSE).on_select(move |_, cx| {
                                second
                                    .update(cx, |view, _| view.tab_command(Command::CloseTab(close.clone())))
                                    .ok();
                            }))
                    })
                },
            ));
        }
        list.child(
            tab_preview("browser-new-tab", cx)
                .tab_index(0)
                .flex()
                .items_center()
                .justify_center()
                .tooltip(|_, cx| Tooltip::new("New tab").build(cx))
                .on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx)))
                .on_drop(cx.listener(|this, drag: &Dragged, _, _| {
                    this.tab_command(Command::MoveTab { target_id: drag.0.clone(), before: None })
                }))
                .child(Icon::new(IconName::Plus).size(IconSize::XLarge).color(cx.theme().colors.icon_on)),
        )
    }
}
