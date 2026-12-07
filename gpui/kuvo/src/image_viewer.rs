//! Unified full-window image viewer ("Stage"): the single image viewer used across the entire app
//! (conversation messages, agent `show_file` pictures, inline markdown images, Outputs popover
//! thumbnails and Images drill-down, Files side panel, Work Queue attachments, and Composer
//! attachments).
//!
//! Mounted once on [`crate::Workspace`] and opened from any view via [`open`]. Renders a full-window
//! dark gallery scrim with floating identity/action pills, edge navigation chevrons (for multi-image
//! galleries), adaptive zoom & checkerboard inspection for tiny assets, and a compact bottom
//! filmstrip.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, Entity, FocusHandle, Focusable, Global, Hsla, Image, ImageFormat,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ObjectFit, ParentElement, PinchEvent, Pixels, Point, Render,
    ScrollHandle, SharedString, Size, StatefulInteractiveElement, Styled, StyledImage as _, Task, WeakEntity, Window,
    WindowId, anchored, deferred, div, img, point, prelude::FluentBuilder as _, px,
};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TypeSize,
    menu::Tooltip,
    small::spinner,
    theme::{Viewer, radius, space},
};

use crate::pictures::{self, Read};

/// Threshold (longest natural side in pixels) at or below which an image is treated as a tiny
/// asset (favicon, icon, badge) and displayed on a transparency checkerboard matte.
const TINY_SIDE: u32 = 96;
/// Maximum number of thumbnails rendered in the bottom filmstrip pill at once.
const FILMSTRIP_WINDOW: usize = 7;
/// Discrete zoom steps for the keyboard's ⌘+ and ⌘−.
const ZOOM_STEPS: &[f32] = &[0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0];
/// The most a picture is zoomed in to, by a pinch too.
const ZOOM_MOST: f32 = 8.0;

/// A single image entry presented in the unified Stage viewer.
#[derive(Clone)]
pub struct ViewerItem {
    /// Stable identifier (e.g., conversation picture id, artifact id, file path).
    pub id: String,
    /// Display filename.
    pub name: String,
    /// Optional caption shown beneath the image.
    pub caption: Option<String>,
    /// Short origin tag shown in the top identity pill ("Conversation", "Outputs", "Files", etc.).
    pub source_tag: SharedString,
    /// Optional local file path (enables the "Open in default app" action when on this Mac).
    pub local_path: Option<PathBuf>,
    /// Current read state of this image.
    pub read: Read,
    /// Optional background loader invoked when `read` is [`Read::Reading`] or retried.
    pub loader: Option<Arc<dyn Fn() -> Read + Send + Sync>>,
}

impl ViewerItem {
    /// Returns the natural byte size when already decoded.
    fn byte_size(&self) -> Option<usize> {
        match &self.read {
            Read::Shown { image, .. } => Some(image.bytes().len()),
            _ => None,
        }
    }
}

/// Callback invoked whenever the viewer's active item changes (`Some(id)`) or closes (`None`).
pub type OnChange = Rc<dyn Fn(Option<&str>, &mut Window, &mut App)>;

/// Request to open the unified Stage viewer on the current window.
pub struct OpenRequest {
    pub items: Vec<ViewerItem>,
    pub active: usize,
    pub return_focus: Option<FocusHandle>,
    pub on_change: Option<OnChange>,
}

/// Global map from window id to that window's mounted [`ImageViewer`] entities: one for each
/// computer's workspace in it, only the shown one's drawn.
#[derive(Default)]
struct ViewerRegistry {
    by_window: HashMap<WindowId, Vec<WeakEntity<ImageViewer>>>,
}

impl Global for ViewerRegistry {}

/// Registers `viewer` as one of `window`'s unified viewers. Called once by `Workspace::new`.
pub(crate) fn register(window: &Window, viewer: &Entity<ImageViewer>, cx: &mut App) {
    let id = window.window_handle().window_id();
    let registry = cx.default_global::<ViewerRegistry>();
    for viewers in registry.by_window.values_mut() {
        viewers.retain(|weak| weak.upgrade().is_some());
    }
    registry.by_window.retain(|_, viewers| !viewers.is_empty());
    registry.by_window.entry(id).or_default().push(viewer.downgrade());
}

/// The viewer of the workspace shown in `window` (the window holds one workspace per computer; a
/// picture opened in a hidden one's viewer would open nowhere you could see, #948).
fn viewer_for(window: &Window, cx: &App) -> Option<Entity<ImageViewer>> {
    let id = window.window_handle().window_id();
    let viewers: Vec<Entity<ImageViewer>> = cx.try_global::<ViewerRegistry>()
        .and_then(|registry| registry.by_window.get(&id))
        .map(|viewers| viewers.iter().filter_map(WeakEntity::upgrade).collect())
        .unwrap_or_default();
    viewers.iter().rev().find(|viewer| viewer.read(cx).shown).or(viewers.last()).cloned()
}

/// Opens the unified Stage image viewer for `window`. Returns `true` if a viewer was registered.
pub fn open(request: OpenRequest, window: &mut Window, cx: &mut App) -> bool {
    let Some(viewer) = viewer_for(window, cx) else {
        return false;
    };
    viewer.update(cx, |viewer, cx| viewer.open_request(request, window, cx));
    true
}

/// Closes the unified Stage image viewer for `window`, if open.
pub fn close(window: &mut Window, cx: &mut App) {
    if let Some(viewer) = viewer_for(window, cx) {
        viewer.update(cx, |viewer, cx| viewer.close(window, cx));
    }
}

/// Whether the unified Stage image viewer is currently open on `window`.
pub fn is_open(window: &Window, cx: &App) -> bool {
    viewer_for(window, cx).is_some_and(|viewer| viewer.read(cx).is_open())
}

/// Zoom mode of the active image in Stage.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Zoom {
    /// Scaled down to fit the stage canvas (never upscaled past 100%).
    Fit,
    /// Explicit zoom multiplier relative to natural pixel size (`1.0` = 100%, `4.0` = 400%).
    Scale(f32),
}

struct Session {
    generation: u64,
    items: Vec<ViewerItem>,
    active: usize,
    zoom: Zoom,
    return_focus: Option<FocusHandle>,
    on_change: Option<OnChange>,
    loading: HashSet<usize>,
    copied: bool,
    copied_task: Option<Task<()>>,
    save_error: Option<String>,
    tasks: Vec<Task<()>>,
    /// Where the picture is scrolled to, zoomed in past the stage.
    scroll: ScrollHandle,
    /// A drag panning it: where the pointer went down, and where it was scrolled to then.
    pan: Option<(Point<Pixels>, Point<Pixels>)>,
}

/// Root-mounted Stage image viewer entity owned by [`crate::Workspace`].
pub struct ImageViewer {
    live: bool,
    /// Its workspace is the one shown in the window (one per computer there).
    shown: bool,
    focus: FocusHandle,
    generation: u64,
    session: Option<Session>,
}

impl ImageViewer {
    pub fn new(live: bool, cx: &mut Context<Self>) -> Self {
        Self {
            live,
            shown: true,
            focus: cx.focus_handle(),
            generation: 0,
            session: None,
        }
    }

    /// Its workspace shown in the window or not: pictures open in the shown one's.
    pub(crate) fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        cx.notify();
    }

    pub fn is_open(&self) -> bool {
        self.session.is_some()
    }

    pub fn active_id(&self) -> Option<&str> {
        let session = self.session.as_ref()?;
        session.items.get(session.active).map(|item| item.id.as_str())
    }

    pub fn open_request(&mut self, request: OpenRequest, window: &mut Window, cx: &mut Context<Self>) {
        if request.items.is_empty() {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        let active = request.active.min(request.items.len() - 1);
        let return_focus = request.return_focus.or_else(|| window.focused(cx));
        let zoom = default_zoom(&request.items[active].read);

        self.session = Some(Session {
            generation: self.generation,
            items: request.items,
            active,
            zoom,
            return_focus,
            on_change: request.on_change,
            loading: HashSet::new(),
            copied: false,
            copied_task: None,
            save_error: None,
            tasks: Vec::new(),
            scroll: ScrollHandle::new(),
            pan: None,
        });
        window.focus(&self.focus, cx);
        self.ensure_loaded(active, cx);
        self.prefetch_filmstrip(cx);
        cx.notify();
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.take() else {
            return;
        };
        if let Some(focus) = session.return_focus {
            window.focus(&focus, cx);
        }
        if let Some(on_change) = session.on_change {
            on_change(None, window, cx);
        }
        cx.notify();
    }

    pub fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let next = session.active as isize + by;
        if let Ok(index) = usize::try_from(next)
            && index < session.items.len()
        {
            self.select(index, window, cx);
        }
    }

    pub fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (on_change, active_id) = {
            let Some(session) = &mut self.session else {
                return;
            };
            if index >= session.items.len() || index == session.active {
                return;
            }
            session.active = index;
            session.zoom = default_zoom(&session.items[index].read);
            session.scroll.set_offset(Point::default());
            session.pan = None;
            session.copied = false;
            session.copied_task = None;
            session.save_error = None;
            (session.on_change.clone(), session.items[index].id.clone())
        };
        self.ensure_loaded(index, cx);
        self.prefetch_filmstrip(cx);
        if let Some(on_change) = on_change {
            on_change(Some(&active_id), window, cx);
        }
        cx.notify();
    }

    /// Updates a specific item's read state (for retry or external sync).
    fn retry_active(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let index = session.active;
        if session.items.get(index).is_some_and(|item| item.loader.is_some()) {
            session.items[index].read = Read::Reading;
            session.loading.remove(&index);
            self.ensure_loaded(index, cx);
            cx.notify();
        }
    }

    fn ensure_loaded(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let Some(item) = session.items.get(index) else {
            return;
        };
        if !matches!(item.read, Read::Reading) || session.loading.contains(&index) {
            return;
        }
        let Some(loader) = item.loader.clone() else {
            return;
        };
        if !self.live {
            let result = loader();
            if let Some(item) = session.items.get_mut(index) {
                item.read = result;
            }
            if index == session.active {
                session.zoom = default_zoom(&session.items[index].read);
            }
            return;
        }
        session.loading.insert(index);
        let generation = session.generation;
        let task = cx.background_executor().spawn(async move { loader() });
        session.tasks.retain(|t| !t.is_ready());
        session.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let Some(session) = this.session.as_mut().filter(|s| s.generation == generation) else {
                    return;
                };
                session.loading.remove(&index);
                if let Some(item) = session.items.get_mut(index) {
                    item.read = result;
                }
                if index == session.active {
                    session.zoom = default_zoom(&session.items[index].read);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn prefetch_filmstrip(&mut self, cx: &mut Context<Self>) {
        let range = {
            let Some(session) = &self.session else {
                return;
            };
            if session.items.len() <= 1 {
                return;
            }
            filmstrip_range(session.active, session.items.len())
        };
        for index in range {
            self.ensure_loaded(index, cx);
        }
    }

    fn zoom_in(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let current = effective_scale(session, window);
        let next = ZOOM_STEPS
            .iter()
            .copied()
            .find(|&step| step > current + 0.02)
            .unwrap_or(*ZOOM_STEPS.last().unwrap());
        session.zoom = Zoom::Scale(next);
        cx.notify();
    }

    fn zoom_out(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let current = effective_scale(session, window);
        let next = ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&step| step < current - 0.02)
            .unwrap_or(ZOOM_STEPS[0]);
        session.zoom = Zoom::Scale(next);
        cx.notify();
    }

    fn toggle_zoom(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let item = &session.items[session.active];
        if let Read::Shown { width, height, .. } = &item.read {
            if is_tiny(*width, *height) {
                let magnified = tiny_default_scale(*width, *height);
                session.zoom = match session.zoom {
                    Zoom::Scale(s) if (s - 1.0).abs() < 0.05 => Zoom::Scale(magnified),
                    _ => Zoom::Scale(1.0),
                };
            } else {
                session.zoom = match session.zoom {
                    Zoom::Fit => Zoom::Scale(1.0),
                    Zoom::Scale(_) => Zoom::Fit,
                };
            }
            cx.notify();
        }
    }

    /// A pinch on the trackpad: zoomed by it around the pointer, the point under it staying there;
    /// back to Fit once it's as small as that.
    fn pinch(&mut self, event: &PinchEvent, window: &Window, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let Read::Shown { width, height, .. } = &session.items[session.active].read else {
            return;
        };
        let (width, height) = (*width, *height);
        let (stage_w, stage_h) = stage_bounds(window, session.items.len() > 1);
        let fit = {
            let (w, h) = pictures::fitted(width, height, stage_w, stage_h);
            (w / width.max(1) as f32).min(h / height.max(1) as f32)
        };
        let old = effective_scale(session, window);
        let new = pinched(old, event.delta, fit);
        if (new - old).abs() < f32::EPSILON {
            return;
        }
        let view = session.scroll.bounds();
        let to_f32 = |p: Point<Pixels>| Point { x: f32::from(p.x), y: f32::from(p.y) };
        let offset = zoom_about(
            to_f32(event.position),
            Bounds { origin: to_f32(view.origin), size: Size { width: f32::from(view.size.width), height: f32::from(view.size.height) } },
            to_f32(session.scroll.offset()),
            old,
            new,
            Size { width: width as f32, height: height as f32 },
            Size { width: stage_w, height: stage_h },
        );
        session.zoom = if new <= fit + 0.001 && !is_tiny(width, height) { Zoom::Fit } else { Zoom::Scale(new) };
        session.scroll.set_offset(point(px(offset.x), px(offset.y)));
        cx.notify();
    }

    fn end_pan(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session.as_mut().filter(|session| session.pan.is_some()) {
            session.pan = None;
            cx.notify();
        }
    }

    /// A drag on a picture zoomed past the stage pans it.
    fn pan_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let Some((from, start)) = session.pan else {
            return;
        };
        let most = session.scroll.max_offset();
        let to = start + (position - from);
        session.scroll.set_offset(point(to.x.clamp(-most.x, px(0.)), to.y.clamp(-most.y, px(0.))));
        cx.notify();
    }

    fn copy_active(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let Some(image) = active_image(session) else {
            return;
        };
        cx.write_to_clipboard(gpui::ClipboardItem::from((*image).clone()));
        session.copied = true;
        let generation = session.generation;
        let active = session.active;
        session.copied_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1400)).await;
            this.update(cx, |this, cx| {
                if let Some(session) = this.session.as_mut()
                    && session.generation == generation
                    && session.active == active
                {
                    session.copied = false;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn save_active(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let Some(image) = active_image(session) else {
            return;
        };
        let name = session.items[session.active].name.clone();
        let bytes = image.bytes().to_vec();
        let dir = kuvo_box::place::home_folder()
            .map(|home| {
                let downloads = home.join("Downloads");
                if downloads.is_dir() { downloads } else { home }
            })
            .unwrap_or_else(std::env::temp_dir);
        let picked = crate::overlay::picking(cx.prompt_for_new_path(&dir, Some(&name)));
        let generation = session.generation;
        session.save_error = None;
        session.tasks.retain(|t| !t.is_ready());
        session.tasks.push(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dest))) = picked.await else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { std::fs::write(&dest, &bytes) })
                .await;
            if let Err(error) = result {
                this.update(cx, |this, cx| {
                    if let Some(session) = this.session.as_mut().filter(|s| s.generation == generation) {
                        session.save_error = Some(format!("Couldn\u{2019}t save image: {error}"));
                        cx.notify();
                    }
                })
                .ok();
            }
        }));
    }

    fn open_active_external(&self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        if let Some(path) = &session.items[session.active].local_path {
            crate::yours::editors::open(path, None, cx);
        }
    }
}

impl Focusable for ImageViewer {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ImageViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(session) = &self.session else {
            return div().into_any_element();
        };
        let item = &session.items[session.active];
        let total = session.items.len();
        let multi = total > 1;
        let can_prev = session.active > 0;
        let can_next = session.active + 1 < total;

        let theme = cx.theme();
        let accent = theme.colors.accent;
        // Dark chrome in every theme, so the picture is what you see.
        let v = theme.colors.viewer.clone();
        let scrim = v.scrim;
        let pill_bg = v.pill;
        let pill_edge = v.ink.opacity(0.14);
        let fg = v.text;
        let fg_muted = v.text_muted;
        let fg_faint = v.text_faint;

        let viewport = window.viewport_size();
        let (stage_w, stage_h) = stage_bounds(window, multi);
        let has_image = matches!(item.read, Read::Shown { .. });
        let dims_meta = match &item.read {
            Read::Shown { width, height, .. } => {
                let dims = format!("{width} \u{00d7} {height}");
                let meta = match item.byte_size() {
                    Some(bytes) => format!("{dims} \u{00b7} {}", format_bytes(bytes)),
                    None => dims,
                };
                Some((meta, format!("picture-dimensions-{width}x{height}")))
            }
            _ => None,
        };

        // Top floating pills: the picture's name centred over it, as Preview and Photos title it,
        // and its actions at the right. The side columns grow alike, so the name stays centred;
        // the left one never narrower than the window's own buttons (in full screen there are none).
        let lights = if window.is_fullscreen() { space::S5 } else { px(crate::title_bar::LIGHTS) };
        let top_bar = div()
            .flex_none()
            .w_full()
            .px(space::S5)
            .pt(space::S5)
            .flex()
            .items_center()
            .gap(space::S3)
            .child(div().flex_1().flex_basis(px(0.)).min_w((lights - space::S5 - space::S3).max(px(0.))))
            // The centred identity pill
            .child(
                div()
                    .id("picture-identity-pill")
                    .debug_selector(|| "picture-identity-pill".into())
                    .min_w_0()
                    .max_w(px(640.))
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .px(space::S3)
                    .h(px(34.))
                    .rounded(radius::PILL)
                    .bg(pill_bg)
                    .border_1()
                    .border_color(pill_edge)
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .px(px(7.))
                            .py(px(1.))
                            .rounded(radius::PILL)
                            .bg(v.ink.opacity(0.10))
                            .text_ui(TypeSize::Caption)
                            .text_color(fg_muted)
                            .child(item.source_tag.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_ui(TypeSize::Small)
                            .medium()
                            .text_color(fg)
                            .child(item.name.clone()),
                    )
                    .when_some(dims_meta, |d, (meta, selector)| {
                        d.child(
                            div()
                                .debug_selector(move || selector.clone())
                                .flex_none()
                                .text_ui(TypeSize::Caption)
                                .text_color(fg_faint)
                                .child(meta),
                        )
                    }),
            )
            // Right floating action pill + prominent Close pill
            .child(
                div()
                    .flex_1()
                    .flex_basis(px(0.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(space::S2)
                    .when(has_image, |d| {
                        let copied = session.copied;
                        let has_local = item.local_path.is_some();
                        d.child(
                            div()
                                .id("picture-actions-pill")
                                .h(px(34.))
                                .px(space::S1_5)
                                .rounded(radius::PILL)
                                .bg(pill_bg)
                                .border_1()
                                .border_color(pill_edge)
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .on_click(|_, _, cx| cx.stop_propagation())
                                .child(stage_action_btn(
                                    "picture-copy",
                                    &v,
                                    if copied { IconName::Check } else { IconName::Copy },
                                    if copied { "Copied to clipboard" } else { "Copy image" },
                                    if copied { accent } else { fg_muted },
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.copy_active(cx);
                                    }),
                                ))
                                .child(stage_action_btn(
                                    "picture-save",
                                    &v,
                                    IconName::ArrowDown,
                                    "Save copy\u{2026}",
                                    fg_muted,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.save_active(cx);
                                    }),
                                ))
                                .when(has_local, |d| {
                                    d.child(stage_action_btn(
                                        "picture-open-external",
                                        &v,
                                        IconName::External,
                                        "Open in default app",
                                        fg_muted,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.open_active_external(cx);
                                        }),
                                    ))
                                }),
                        )
                    })
                    .child(
                        div()
                            .id("picture-close")
                            .debug_selector(|| "picture-close".into())
                            .size(px(34.))
                            .rounded(radius::PILL)
                            .bg(pill_bg)
                            .border_1()
                            .border_color(v.ink.opacity(0.22))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(v.pill_hover))
                            .tooltip(|_, cx| Tooltip::new("Close (Esc)").build(cx))
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.close(window, cx);
                            }))
                            .child(Icon::new(IconName::Close).size(IconSize::Nav).color(fg)),
                    ),
            );

        // Center stage body
        let stage_body: AnyElement = match &item.read {
            Read::Shown { image, width, height, .. } => {
                let tiny = is_tiny(*width, *height);
                let (draw_w, draw_h, scrollable) =
                    displayed_size(*width, *height, session.zoom, stage_w, stage_h);

                let frame: AnyElement = if tiny {
                    div()
                        .id("picture-stage-tiny")
                        .debug_selector(|| "picture-stage-tiny".into())
                        .relative()
                        .w(px(draw_w.max(64.) + 40.))
                        .h(px(draw_h.max(64.) + 40.))
                        .rounded(radius::CARD)
                        .overflow_hidden()
                        .border_1()
                        .border_color(v.ink.opacity(0.22))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            img(checkerboard_image())
                                .absolute()
                                .inset_0()
                                .size_full()
                                .object_fit(ObjectFit::Cover),
                        )
                        .child(
                            div()
                                .relative()
                                .w(px(draw_w))
                                .h(px(draw_h))
                                .child(img(image.clone()).size_full().object_fit(ObjectFit::Contain)),
                        )
                        .into_any_element()
                } else {
                    // One view for it, Fit or zoomed: past the stage, it scrolls (two fingers) and
                    // pans (a drag); a double click goes between Fit and 100%.
                    let panning = session.pan.is_some();
                    div()
                        .id("picture-stage-view")
                        .debug_selector(move || if scrollable { "picture-stage-scroll".into() } else { "picture-stage-frame".into() })
                        .max_w(px(stage_w))
                        .max_h(px(stage_h))
                        .rounded(radius::CARD)
                        .overflow_scroll()
                        .track_scroll(&session.scroll)
                        .border_1()
                        .border_color(v.ink.opacity(if scrollable { 0.18 } else { 0.14 }))
                        .when(scrollable, |d| d.cursor(if panning { CursorStyle::ClosedHand } else { CursorStyle::OpenHand }))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                            // (A pan's press is the picture's: let go over the backdrop, it doesn't
                            // close the viewer.)
                            cx.stop_propagation();
                            if let Some(session) = this.session.as_mut().filter(|_| scrollable) {
                                session.pan = Some((event.position, session.scroll.offset()));
                                cx.notify();
                            }
                        }))
                        .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                            if event.pressed_button == Some(MouseButton::Left) {
                                this.pan_to(event.position, cx);
                            }
                        }))
                        .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_pan(cx)))
                        .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_pan(cx)))
                        .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                            cx.stop_propagation();
                            if event.click_count() == 2 {
                                this.toggle_zoom(cx);
                            }
                        }))
                        .child(
                            div()
                                .w(px(draw_w))
                                .h(px(draw_h))
                                .child(img(image.clone()).size_full().object_fit(ObjectFit::Contain)),
                        )
                        .into_any_element()
                };
                frame
            }
            Read::Missing => div()
                .id("picture-stage-missing")
                .px(space::S5)
                .py(space::S4)
                .rounded(radius::CARD)
                .bg(pill_bg)
                .border_1()
                .border_color(pill_edge)
                .flex()
                .flex_col()
                .items_center()
                .gap(space::S2)
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(Icon::new(IconName::Image).size(IconSize::Card).color(fg_muted))
                .child(
                    div()
                        .text_ui(TypeSize::Body)
                        .text_color(fg)
                        .child("That file isn\u{2019}t there anymore."),
                )
                .into_any_element(),
            Read::Failed { why, again } => {
                let can_retry = *again && item.loader.is_some();
                div()
                    .id("picture-stage-failed")
                    .px(space::S5)
                    .py(space::S4)
                    .rounded(radius::CARD)
                    .bg(pill_bg)
                    .border_1()
                    .border_color(pill_edge)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(space::S2)
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(Icon::new(IconName::Image).size(IconSize::Card).color(fg_muted))
                    .child(div().text_ui(TypeSize::Body).text_color(fg).child(why.clone()))
                    .when(can_retry, |d| {
                        d.child(
                            Button::new("picture-retry", "Try Again")
                                .size(ButtonSize::Small)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.retry_active(cx);
                                })),
                        )
                    })
                    .into_any_element()
            }
            Read::Reading => div()
                .id("picture-stage-loading")
                .flex()
                .flex_col()
                .items_center()
                .gap(space::S2)
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(spinner("viewer-reading", IconSize::Card, fg))
                .child(div().text_ui(TypeSize::Caption).text_color(fg_muted).child("Loading image\u{2026}"))
                .into_any_element(),
        };

        let stage_canvas = div()
            .id("picture-stage-canvas")
            .on_pinch(cx.listener(|this, event: &PinchEvent, window, cx| this.pinch(event, window, cx)))
            .flex_1()
            .min_h_0()
            .w_full()
            .px(space::S5)
            .py(space::S3)
            .flex()
            .items_center()
            .justify_center()
            .gap(space::S4)
            .when(multi, |d| {
                d.child(stage_nav_btn(
                    "picture-prev",
                    &v,
                    IconName::ChevronLeft,
                    "Previous image (\u{2190})",
                    can_prev,
                    fg,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.step(-1, window, cx);
                    }),
                ))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(space::S2)
                    .child(stage_body)
                    .when_some(item.caption.clone(), |d, caption| {
                        d.child(
                            div()
                                .id("picture-caption")
                                .max_w(px(640.))
                                .px(space::S3)
                                .py(px(3.))
                                .rounded(radius::PILL)
                                .bg(v.caption)
                                .text_ui(TypeSize::Small)
                                .text_color(fg_muted)
                                .text_center()
                                .truncate()
                                .on_click(|_, _, cx| cx.stop_propagation())
                                .child(caption),
                        )
                    })
                    .when_some(session.save_error.clone(), |d, err| {
                        d.child(
                            div()
                                .px(space::S3)
                                .py(px(3.))
                                .rounded(radius::PILL)
                                .bg(pill_bg)
                                .text_ui(TypeSize::Caption)
                                .text_color(theme.colors.danger)
                                .child(err),
                        )
                    }),
            )
            .when(multi, |d| {
                d.child(stage_nav_btn(
                    "picture-next",
                    &v,
                    IconName::ChevronRight,
                    "Next image (\u{2192})",
                    can_next,
                    fg,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.step(1, window, cx);
                    }),
                ))
            });

        // Bottom floating dock: the filmstrip pill (several pictures). Zoom is a pinch, a double
        // click, or ⌘+ ⌘− ⌘0: no buttons.
        let filmstrip = multi.then(|| {
            let range = filmstrip_range(session.active, total);
            let active = session.active;
            div()
                .id("picture-filmstrip")
                .debug_selector(|| "picture-filmstrip".into())
                .px(space::S2)
                .py(space::S1_5)
                .rounded(radius::POPOVER)
                .bg(pill_bg)
                .border_1()
                .border_color(pill_edge)
                .flex()
                .items_center()
                .gap(space::S1_5)
                .on_click(|_, _, cx| cx.stop_propagation())
                .children(range.map(|index| {
                    let entry = &session.items[index];
                    let selected = index == active;
                    let thumb_el: AnyElement = match &entry.read {
                        Read::Shown { thumb, .. } => {
                            img(thumb.clone()).size_full().rounded(radius::SMALL - px(2.)).object_fit(ObjectFit::Cover).into_any_element()
                        }
                        _ => div()
                            .size_full()
                            .bg(v.ink.opacity(0.08))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(IconName::Image).size(IconSize::XSmall).color(fg_faint))
                            .into_any_element(),
                    };
                    let title = entry.name.clone();
                    div()
                        .id(("picture-thumb", index))
                        .debug_selector(move || format!("picture-thumb-{index}"))
                        .w(px(50.))
                        .h(px(34.))
                        .rounded(radius::SMALL)
                        .overflow_hidden()
                        .border_2()
                        .border_color(if selected { accent } else { v.ink.opacity(0.14) })
                        .opacity(if selected { 1.0 } else { 0.62 })
                        .cursor_pointer()
                        .hover(|s| s.opacity(1.0))
                        .tooltip(move |_, cx| Tooltip::new(title.clone()).build(cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.select(index, window, cx);
                        }))
                        .child(thumb_el)
                }))
                .child(
                    div()
                        .debug_selector(|| "picture-counter".into())
                        .pl(space::S1_5)
                        .pr(space::S1)
                        .text_mono(TypeSize::Caption)
                        .text_color(fg_muted)
                        .child(format!("{} / {}", active + 1, total)),
                )
        });

        let bottom_dock = div()
            .flex_none()
            .w_full()
            .px(space::S5)
            .pb(space::S5)
            .flex()
            .items_center()
            .justify_center()
            .gap(space::S3)
            .children(filmstrip);

        let overlay = div()
            .id("picture-viewer-layer")
            .debug_selector(|| "picture-viewer".into())
            .w(viewport.width)
            .h(viewport.height)
            .occlude()
            .track_focus(&self.focus)
            .bg(scrim)
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.close(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        this.close(window, cx);
                        cx.stop_propagation();
                    }
                    "left" => {
                        this.step(-1, window, cx);
                        cx.stop_propagation();
                    }
                    "right" => {
                        this.step(1, window, cx);
                        cx.stop_propagation();
                    }
                    "+" | "=" => {
                        this.zoom_in(window, cx);
                        cx.stop_propagation();
                    }
                    "-" => {
                        this.zoom_out(window, cx);
                        cx.stop_propagation();
                    }
                    "0" => {
                        this.toggle_zoom(cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(top_bar)
            .child(stage_canvas)
            .child(bottom_dock);

        deferred(anchored().position(point(px(0.), px(0.))).child(overlay))
            .with_priority(10)
            .into_any_element()
    }
}

fn active_image(session: &Session) -> Option<Arc<Image>> {
    match &session.items.get(session.active)?.read {
        Read::Shown { image, .. } => Some(image.clone()),
        _ => None,
    }
}

fn is_tiny(width: u32, height: u32) -> bool {
    width.max(height) <= TINY_SIDE
}

fn tiny_default_scale(width: u32, height: u32) -> f32 {
    if width.max(height) <= 48 { 4.0 } else { 2.0 }
}

fn default_zoom(read: &Read) -> Zoom {
    match read {
        Read::Shown { width, height, .. } if is_tiny(*width, *height) => {
            Zoom::Scale(tiny_default_scale(*width, *height))
        }
        _ => Zoom::Fit,
    }
}

fn stage_bounds(window: &Window, multi: bool) -> (f32, f32) {
    let size = window.viewport_size();
    let horizontal_chrome = if multi { 184. } else { 96. };
    let vertical_chrome = 188.;
    (
        (f32::from(size.width) - horizontal_chrome).max(160.),
        (f32::from(size.height) - vertical_chrome).max(140.),
    )
}

fn effective_scale(session: &Session, window: &Window) -> f32 {
    match session.zoom {
        Zoom::Scale(s) => s,
        Zoom::Fit => match &session.items[session.active].read {
            Read::Shown { width, height, .. } => {
                let (max_w, max_h) = stage_bounds(window, session.items.len() > 1);
                let (w, h) = pictures::fitted(*width, *height, max_w, max_h);
                (w / (*width).max(1) as f32).min(h / (*height).max(1) as f32)
            }
            _ => 1.0,
        },
    }
}

fn displayed_size(width: u32, height: u32, zoom: Zoom, max_w: f32, max_h: f32) -> (f32, f32, bool) {
    match zoom {
        Zoom::Fit => {
            let (w, h) = pictures::fitted(width, height, max_w, max_h);
            (w, h, false)
        }
        Zoom::Scale(scale) => {
            let w = (width as f32 * scale).max(1.);
            let h = (height as f32 * scale).max(1.);
            let scrollable = w > max_w + 1. || h > max_h + 1.;
            (w, h, scrollable)
        }
    }
}

/// The scale a pinch of `delta` takes a picture at `scale` to: no smaller than it fits the stage
/// (or than 100%, for one smaller than that), no bigger than [`ZOOM_MOST`].
fn pinched(scale: f32, delta: f32, fit: f32) -> f32 {
    (scale * (1. + delta)).clamp(fit.min(1.), ZOOM_MOST)
}

/// Where a picture's view is scrolled to (≤ 0, as GPUI's offsets go) as it's zoomed from `old` to
/// `new` about `pointer`: the picture's point under the pointer stays under it, and the view never
/// scrolls past the picture's edges. `view` is the view as it was drawn, scrolled to `offset`; it
/// stays centred in the stage, sized to the zoomed picture up to `stage`. `picture`: its size at
/// 100%.
fn zoom_about(pointer: Point<f32>, view: Bounds<f32>, offset: Point<f32>, old: f32, new: f32, picture: Size<f32>, stage: Size<f32>) -> Point<f32> {
    let content = Size { width: picture.width * new, height: picture.height * new };
    let size = Size { width: content.width.min(stage.width), height: content.height.min(stage.height) };
    let center = Point { x: view.origin.x + view.size.width / 2., y: view.origin.y + view.size.height / 2. };
    let origin = Point { x: center.x - size.width / 2., y: center.y - size.height / 2. };
    let axis = |pointer: f32, old_origin: f32, old_offset: f32, origin: f32, content: f32, size: f32| {
        // The picture's point under the pointer, at 100%; then where the view puts it now.
        let at = (pointer - old_origin - old_offset) / old.max(f32::EPSILON);
        (pointer - origin - at * new).clamp(-(content - size).max(0.), 0.)
    };
    Point {
        x: axis(pointer.x, view.origin.x, offset.x, origin.x, content.width, size.width),
        y: axis(pointer.y, view.origin.y, offset.y, origin.y, content.height, size.height),
    }
}

fn filmstrip_range(active: usize, total: usize) -> std::ops::Range<usize> {
    if total <= FILMSTRIP_WINDOW {
        return 0..total;
    }
    let half = FILMSTRIP_WINDOW / 2;
    let start = active.saturating_sub(half).min(total - FILMSTRIP_WINDOW);
    start..(start + FILMSTRIP_WINDOW)
}

fn stage_action_btn(
    id: &'static str,
    v: &Viewer,
    icon: IconName,
    tooltip: &'static str,
    color: Hsla,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .size(px(26.))
        .rounded(radius::PILL)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(v.ink.opacity(0.14)))
        .tooltip(move |_, cx| Tooltip::new(tooltip).build(cx))
        .on_click(on_click)
        .child(Icon::new(icon).size(IconSize::Nav).color(color))
        .into_any_element()
}

fn stage_nav_btn(
    id: &'static str,
    v: &Viewer,
    icon: IconName,
    tooltip: &'static str,
    enabled: bool,
    fg: Hsla,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let pill_pressed = v.pill_pressed;
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex_none()
        .size(px(40.))
        .rounded(radius::PILL)
        .bg(v.pill)
        .border_1()
        .border_color(v.ink.opacity(if enabled { 0.16 } else { 0.08 }))
        .opacity(if enabled { 1.0 } else { 0.35 })
        .flex()
        .items_center()
        .justify_center()
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(pill_pressed))
                .tooltip(move |_, cx| Tooltip::new(tooltip).build(cx))
                .on_click(on_click)
        })
        .when(!enabled, |d| d.on_click(|_, _, cx| cx.stop_propagation()))
        .child(Icon::new(icon).size(IconSize::Medium).color(fg))
        .into_any_element()
}

fn format_bytes(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", (b / KB).max(1.0))
    } else {
        format!("{bytes} B")
    }
}

fn checkerboard_image() -> Arc<Image> {
    static CHECKER: OnceLock<Arc<Image>> = OnceLock::new();
    CHECKER
        .get_or_init(|| {
            let img = image::RgbaImage::from_fn(256, 256, |x, y| {
                let light = ((x / 12) + (y / 12)) % 2 == 0;
                if light {
                    image::Rgba([56, 58, 66, 255])
                } else {
                    image::Rgba([38, 40, 46, 255])
                }
            });
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, image::ImageFormat::Png).expect("checkerboard PNG");
            Arc::new(Image::from_bytes(ImageFormat::Png, out.into_inner()))
        })
        .clone()
}

/// Converts a file path on disk into a `file://` URI suitable for `kuvo_box::pictures::Source::File`.
pub(crate) fn file_uri(path: &str) -> String {
    if path.starts_with("file://") {
        path.to_owned()
    } else {
        kuvo_box::pictures::file_uri(path)
    }
}

/// Whether `path` looks like an image file supported by the Stage viewer.
pub(crate) fn is_image_path(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "tif" | "tiff" | "ico")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uri_escapes_filename_and_preserves_existing_addresses() {
        let uri = "file:///tmp/scene%20%231%3F%20100%25%20%C3%BC.png";
        assert_eq!(file_uri("/tmp/scene #1? 100% ü.png"), uri);
        assert_eq!(file_uri(uri), uri);
    }

    fn at(x: f32, y: f32) -> Point<f32> {
        Point { x, y }
    }

    /// A 2000×1000 picture fitted to a 1000×600 stage (half size), its view at (100, 50).
    fn fitted() -> (Bounds<f32>, Size<f32>, Size<f32>) {
        (Bounds { origin: at(100., 50.), size: Size { width: 1000., height: 500. } }, Size { width: 2000., height: 1000. }, Size { width: 1000., height: 600. })
    }

    /// The user's (12-02): zoom by pinching, about the pointer. The picture's point under the
    /// pointer stays under it as it's zoomed in, then out again.
    #[test]
    fn a_pinch_zooms_about_the_pointer() {
        let (view, picture, stage) = fitted();
        // At the view's centre: the picture's centre stays there, the view scrolled to it.
        let offset = zoom_about(at(600., 300.), view, at(0., 0.), 0.5, 1., picture, stage);
        assert_eq!(offset, at(-500., -200.));
        // At a point off centre, the point under the pointer (the picture's 400, 200) stays put:
        // at 100% the view is the stage, centred where the fitted view was.
        let offset = zoom_about(at(300., 150.), view, at(0., 0.), 0.5, 1., picture, stage);
        let view_now = Bounds { origin: at(100., 0.), size: Size { width: 1000., height: 600. } };
        let under = |offset: Point<f32>, scale: f32| at((300. - view_now.origin.x - offset.x) / scale, (150. - view_now.origin.y - offset.y) / scale);
        assert_eq!(under(offset, 1.), at(400., 200.));
        // And back out to where it fits: no scroll left.
        assert_eq!(zoom_about(at(300., 150.), view_now, offset, 1., 0.5, picture, stage), at(0., 0.));
    }

    /// Zoomed in about a corner, the view stays on the picture: never scrolled past its edges.
    #[test]
    fn a_pinch_never_scrolls_past_the_pictures_edges() {
        let (view, picture, stage) = fitted();
        assert_eq!(zoom_about(at(100., 50.), view, at(0., 0.), 0.5, 2., picture, stage), at(0., 0.), "its top left stays at the view's");
        let corner = zoom_about(at(1100., 550.), view, at(0., 0.), 0.5, 2., picture, stage);
        assert_eq!(corner, at(-(4000. - 1000.), -(2000. - 600.)), "its bottom right at the view's");
    }

    /// A pinch goes no smaller than the picture fits (100% for a small one) and no bigger than 800%.
    #[test]
    fn a_pinch_stays_between_fit_and_its_most() {
        assert_eq!(pinched(0.5, -0.5, 0.5), 0.5);
        assert_eq!(pinched(0.5, 0.2, 0.5), 0.6);
        assert_eq!(pinched(7.0, 0.5, 0.5), ZOOM_MOST);
        assert_eq!(pinched(1.2, -0.9, 3.0), 1.0, "a small picture: no smaller than 100%");
    }

    #[test]
    fn filmstrip_window_centers_around_active_index() {
        assert_eq!(filmstrip_range(0, 3), 0..3);
        assert_eq!(filmstrip_range(0, 12), 0..7);
        assert_eq!(filmstrip_range(5, 12), 2..9);
        assert_eq!(filmstrip_range(11, 12), 5..12);
    }

    #[test]
    fn tiny_images_default_to_magnified_zoom_and_large_images_fit() {
        let tiny = Read::Shown {
            image: checkerboard_image(),
            thumb: checkerboard_image(),
            width: 32,
            height: 32,
        };
        assert_eq!(default_zoom(&tiny), Zoom::Scale(4.0));

        let medium_small = Read::Shown {
            image: checkerboard_image(),
            thumb: checkerboard_image(),
            width: 80,
            height: 80,
        };
        assert_eq!(default_zoom(&medium_small), Zoom::Scale(2.0));

        let normal = Read::Shown {
            image: checkerboard_image(),
            thumb: checkerboard_image(),
            width: 1440,
            height: 900,
        };
        assert_eq!(default_zoom(&normal), Zoom::Fit);
    }
}
