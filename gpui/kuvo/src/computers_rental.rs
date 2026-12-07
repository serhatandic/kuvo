//! A rented sandbox whose plan ended (#5065): its one calm banner, with Export Data and Resubscribe
//! where its box offers them, and its export to a file the user picks.
//!
//! Every word is its box's (`computers[].sandbox.banner` and `.export`), and so are the export's
//! bytes, size and verification: this app opens the native Save dialog, writes what the box streams
//! to the picked file, syncs it and says how many bytes it saved; its box says whether that's the
//! whole export, verified. A file that didn't save whole is removed (the stream can't resume).
//! The export runs here, apart from any page, so it goes on while the user looks elsewhere.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gpui::{AnyElement, App, Context, Global, InteractiveElement as _, StatefulInteractiveElement as _, IntoElement, ParentElement, SharedString, Styled, Task, div, prelude::FluentBuilder as _, px};
use kuvo_box::BoxClient;
use kuvo_box::plans::{Banner, Export};
use kuvo_box::transport::Closer;
use kuvo_ui::{
    ActiveTheme, Icon, IconName, StyledType, TypeSize,
    button::{Button, ButtonSize},
    theme::{radius, space},
};

use super::{ComputersEvent, ComputersView};

/// The exports this app is writing now, by rental id, and the file each last went to (Try Again
/// writes there again).
#[derive(Default)]
pub struct Exports {
    running: HashMap<String, Running>,
    last: HashMap<String, PathBuf>,
    /// Why the last try didn't begin: its box's refusal, or the file couldn't be written.
    problems: HashMap<String, String>,
}

struct Running {
    closer: Arc<Mutex<Option<Closer>>>,
    _task: Task<()>,
}

impl Global for Exports {}

impl Exports {
    fn get(cx: &mut App) -> &mut Exports {
        cx.default_global::<Exports>()
    }

    /// Whether this app is writing rental `id`'s export now.
    pub fn running(id: &str, cx: &App) -> bool {
        cx.try_global::<Exports>().is_some_and(|exports| exports.running.contains_key(id))
    }

    /// Why rental `id`'s last export didn't begin, where it didn't.
    pub fn problem(id: &str, cx: &App) -> Option<String> {
        cx.try_global::<Exports>().and_then(|exports| exports.problems.get(id).cloned())
    }
}

/// Where the Save dialog opens: Downloads, else home.
fn downloads() -> PathBuf {
    kuvo_box::place::home_folder()
        .map(|home| {
            let downloads = home.join("Downloads");
            if downloads.is_dir() { downloads } else { home }
        })
        .unwrap_or_else(std::env::temp_dir)
}

/// Export Data: the native Save dialog, with its box's file name, then the export written there.
/// `again`: Try Again, to the file it last went to (the dialog where there's none).
pub fn export(client: BoxClient, id: String, file_name: String, again: bool, cx: &mut App) {
    if Exports::get(cx).running.contains_key(&id) {
        return;
    }
    if again && let Some(path) = Exports::get(cx).last.get(&id).cloned() {
        return write(client, id, path, cx);
    }
    let picked = crate::overlay::picking(cx.prompt_for_new_path(&downloads(), Some(&file_name)));
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(path))) = picked.await else { return };
        cx.update(|cx| write(client, id, path, cx));
    })
    .detach();
}

/// Writes rental `id`'s export to `path`, off this thread, then says how much was saved.
fn write(client: BoxClient, id: String, path: PathBuf, cx: &mut App) {
    // (Asked again past the Save dialog: Export Data on its page and over a conversation at once.)
    if Exports::get(cx).running.contains_key(&id) {
        return;
    }
    let closer: Arc<Mutex<Option<Closer>>> = Arc::default();
    let held = closer.clone();
    let (rental, file) = (id.clone(), path.clone());
    let work = cx.background_executor().spawn(async move {
        let Ok(created) = std::fs::File::create(&file) else {
            let name = file.file_name().map_or_else(|| file.to_string_lossy().into_owned(), |name| name.to_string_lossy().into_owned());
            return Some(format!("Kuvo Code couldn’t write “{name}” there. Pick another folder."));
        };
        let mut out = std::io::BufWriter::new(created);
        let streamed = client.export_rental(&rental, &mut out, &|closer| {
            *held.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(closer);
            true
        });
        let problem = match streamed {
            // Refused before it began: its box's words, and nothing to tell it.
            Err(kuvo_box::Error::Refused(refusal)) => Some(refusal.message),
            Err(_) => {
                // (Stopped part way: its box is told, so it says the download failed.)
                let _ = client.export_saved(&rental, 0, "");
                None
            }
            Ok(bytes) => {
                let synced = out.flush().and_then(|()| out.get_ref().sync_all());
                let said = client.export_saved(&rental, if synced.is_ok() { bytes } else { 0 }, &file.to_string_lossy());
                if said.is_ok_and(|export| export.state == "saved") {
                    return None;
                }
                None
            }
        };
        // (Only a whole, verified export stays: a part can't be resumed.)
        drop(out);
        let _ = std::fs::remove_file(&file);
        problem
    });
    let finished = id.clone();
    let task = cx.spawn(async move |cx| {
        let problem = work.await;
        cx.update(|cx| {
            let exports = Exports::get(cx);
            exports.running.remove(&finished);
            match problem {
                Some(problem) => exports.problems.insert(finished, problem),
                None => exports.problems.remove(&finished),
            };
            cx.refresh_windows();
        });
    });
    let exports = Exports::get(cx);
    exports.last.insert(id.clone(), path);
    exports.problems.remove(&id);
    exports.running.insert(id, Running { closer, _task: task });
}

/// Cancel: its box forgets the export and stops sending; the part written here is removed.
pub fn cancel(client: BoxClient, id: String, cx: &mut App) {
    let closer = Exports::get(cx).running.get(&id).map(|running| running.closer.clone());
    cx.background_executor()
        .spawn(async move {
            let _ = client.cancel_export(&id);
            if let Some(closer) = closer.and_then(|closer| closer.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()) {
                closer.close();
            }
        })
        .detach();
}

impl ComputersView {
    /// The banner of a sandbox whose plan ended: when it deletes, said whole, then how its export
    /// stands (or Export Data), and Resubscribe where its box offers it.
    pub(super) fn ended_card(&mut self, rental: String, banner: Banner, export: Option<Export>, here: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let writing = Exports::running(&rental, cx);
        let client = self.client.clone();
        let button = |key: &str, label: String| Button::new(SharedString::from(format!("sandbox-ended-{key}")), label).size(ButtonSize::Small);
        // What it says under its title: the export, as its box says it, before its actions in one
        // row, so the banner keeps one height whatever the export's state.
        let state = export.as_ref().map(|export| export.state.as_str());
        let words: Option<AnyElement> = export.as_ref().map(|export| {
            let color = match export.state.as_str() { "failed" => c.danger, "saved" => c.success, _ => c.text_muted };
            let line = whole_on_hover(div().id("sandbox-export-words").debug_selector(|| "sandbox-export-words".into()), export.words.clone()).min_w_0().truncate().text_ui(TypeSize::Small).text_color(color).child(export.words.clone());
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(space::S2)
                .child(line)
                .children(export.fraction().filter(|_| export.state == "exporting").map(|fraction| div().flex_none().child(super::progress_bar(fraction, px(160.), cx))))
                .into_any_element()
        });
        let mut actions: Vec<AnyElement> = Vec::new();
        match (state, &export) {
            (Some("exporting" | "verifying"), Some(export)) => {
                if let Some(label) = export.cancel_label.clone() {
                    let (client, id) = (client.clone(), rental.clone());
                    actions.push(div().debug_selector(|| "sandbox-export-cancel".into()).child(button("cancel", label).on_click(cx.listener(move |_, _, _, cx| cancel(client.clone(), id.clone(), cx)))).into_any_element());
                }
            }
            (Some("saved"), Some(export)) => {
                if let (Some(label), Some(path)) = (export.reveal_label.clone(), export.path.clone()) {
                    actions.push(div().debug_selector(|| "sandbox-export-reveal".into()).child(button("reveal", label).primary().on_click(move |_, _, cx| cx.reveal_path(std::path::Path::new(&path)))).into_any_element());
                }
            }
            (Some("failed"), Some(export)) if here => {
                if let Some(label) = export.retry_label.clone() {
                    let (client, id, name) = (client.clone(), rental.clone(), banner.file_name.clone());
                    actions.push(div().debug_selector(|| "sandbox-export-retry".into()).child(button("retry", label).primary().disabled(writing).on_click(cx.listener(move |_, _, _, cx| export_from(client.clone(), id.clone(), name.clone(), true, cx)))).into_any_element());
                }
            }
            _ => {}
        }
        // Export Data first where nothing's under way, then Resubscribe where it's offered.
        if !matches!(state, Some("exporting" | "verifying" | "failed")) && here && let Some(label) = banner.export_label.clone() {
            let (client, id, name) = (client.clone(), rental.clone(), banner.file_name.clone());
            let primary = state != Some("saved");
            actions.push(div().debug_selector(|| "sandbox-export".into()).child(button("export", label).when(primary, |b| b.primary()).disabled(writing).on_click(cx.listener(move |_, _, _, cx| export_from(client.clone(), id.clone(), name.clone(), false, cx)))).into_any_element());
        }
        if let Some(label) = banner.resubscribe_label.clone() {
            actions.push(div().debug_selector(|| "sandbox-resubscribe".into()).child(button("resubscribe", label).on_click(cx.listener(|_, _, _, cx| cx.emit(ComputersEvent::Select(Some("plans".into())))))).into_any_element());
        }
        let note = (!here || banner.export_label.is_none()).then(|| banner.export_note.clone()).flatten();
        // Why the last try didn't begin, until the next.
        let problem = (!writing && !matches!(state, Some("exporting" | "verifying"))).then(|| Exports::problem(&rental, cx)).flatten();
        div()
            .pt(space::S4)
            .child(
                div()
                    .debug_selector(|| "sandbox-ended".into())
                    .flex()
                    .items_start()
                    .gap(space::S3)
                    .px(space::S5)
                    .py(space::S4)
                    .rounded(radius::POPOVER)
                    .bg(c.warning.opacity(0.08))
                    .border_1()
                    .border_color(c.warning.opacity(0.35))
                    .child(div().pt(px(1.)).flex_none().child(Icon::new(IconName::Warning).color(c.warning)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(space::S2)
                            .child(div().debug_selector(|| "sandbox-ended-title".into()).text_ui(TypeSize::Body).medium().text_color(c.text).child(banner.title.clone()))
                            .children(note.map(|note| div().debug_selector(|| "sandbox-export-note".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(note)))
                            // (One row, one height: how the export stands, or why the last try
                            // didn't begin, then its actions.)
                            .when(problem.is_some() || words.is_some() || !actions.is_empty(), |d| {
                                d.child(
                                    div()
                                        .h(px(28.))
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(space::S3)
                                        .children(match problem {
                                            Some(problem) => Some(whole_on_hover(div().id("sandbox-export-problem").debug_selector(|| "sandbox-export-problem".into()), problem.clone()).min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.danger).child(problem).into_any_element()),
                                            None => words,
                                        })
                                        .child(div().flex_none().flex().items_center().gap(space::S2).children(actions)),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
}

/// Words cut short in the banner's one row, said whole as you point at them.
fn whole_on_hover(element: gpui::Stateful<gpui::Div>, words: String) -> gpui::Stateful<gpui::Div> {
    let words: SharedString = words.into();
    element.tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(words.clone()).build(cx))
}

/// Export Data or Try Again on the page: written by this app, apart from the page.
fn export_from(client: BoxClient, id: String, file_name: String, again: bool, cx: &mut Context<ComputersView>) {
    export(client, id, file_name, again, cx);
    cx.notify();
}
