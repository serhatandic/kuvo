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
    ActiveTheme, Icon, IconName, IconSize, ListRow, StyledType, TypeSize,
    button::{Button, ButtonSize},
    small::spinner,
    theme::space,
};

use super::ComputersView;

/// The exports this app is writing now, by rental id, and the file each last went to (Try Again
/// writes there again).
#[derive(Default)]
pub struct Exports {
    running: HashMap<String, Running>,
    last: HashMap<String, PathBuf>,
    /// Why the last try didn't begin: its box's refusal, or the file couldn't be written.
    problems: HashMap<String, String>,
}

// Cancel and the final rename use the same lock. Closing the socket alone
// cannot interrupt buffered bytes or a filesystem sync.
#[derive(Default)]
enum Publication {
    #[default]
    Connecting,
    Writing(Closer),
    Canceled,
    Published,
}

impl Publication {
    fn cancel(&mut self) -> Option<Closer> {
        if matches!(self, Self::Published) { return None; }
        match std::mem::replace(self, Self::Canceled) {
            Self::Writing(closer) => Some(closer),
            _ => None,
        }
    }
}

struct Running {
    closer: Arc<Mutex<Publication>>,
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
    let picked = cx.prompt_for_new_path(&downloads(), Some(&file_name));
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
    let closer: Arc<Mutex<Publication>> = Arc::default();
    let held = closer.clone();
    let (rental, file) = (id.clone(), path.clone());
    let work = cx.background_executor().spawn(async move {
        write_export(client, rental, file, held)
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

fn write_export(client: BoxClient, rental: String, file: PathBuf, held: Arc<Mutex<Publication>>) -> Option<String> {
    // The Save dialog can name a previous good export. Keep it intact until
    // the box verifies this download, even on a disconnect or cancellation.
    let folder = file.parent().unwrap_or_else(|| std::path::Path::new("."));
    let failed = || {
        let name = file.file_name().map_or_else(|| file.to_string_lossy().into_owned(), |name| name.to_string_lossy().into_owned());
        Some(format!("Kuvo couldn’t write “{name}” there. Pick another folder."))
    };
    let Ok(mut staged) = tempfile::NamedTempFile::new_in(folder) else { return failed() };
    let mut out = std::io::BufWriter::new(staged.as_file_mut());
    let streamed = client.export_rental(&rental, folder, &mut out, &|closer| {
        let mut state = held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(*state, Publication::Canceled) { return false; }
        *state = Publication::Writing(closer);
        true
    });
    let bytes = match streamed {
        Err(kuvo_box::Error::Refused(refusal)) => return Some(refusal.message),
        Err(_) => {
            let _ = client.export_saved(&rental, 0, "");
            return None;
        }
        Ok(bytes) => bytes,
    };
    if out.flush().and_then(|()| out.get_ref().sync_all()).is_err() {
        let _ = client.export_saved(&rental, 0, "");
        return failed();
    }
    drop(out);
    let mut state = held.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if matches!(*state, Publication::Canceled) { return None; }
    if staged.persist(&file).is_err() {
        drop(state);
        let _ = client.export_saved(&rental, 0, "");
        return failed();
    }
    *state = Publication::Published;
    drop(state);
    // Once acknowledged the box can show Saved. Losing its reply must
    // never discard the file it just told the owner was there.
    match client.export_saved(&rental, bytes, &file.to_string_lossy()) {
        Ok(export) if export.state == "saved" => None,
        _ => Some("The file was saved, but Kuvo couldn’t confirm the export.".into()),
    }
}

#[test]
fn an_interrupted_export_keeps_the_file_previously_saved_there() {
    use kuvo_box::local::{LocalServer, Speaker};
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("Sandbox.tar");
    std::fs::write(&file, b"an earlier verified export").unwrap();
    // A private box folder with no resident: the export can't start.
    let client = BoxClient::new(LocalServer::recorded(folder.path(), Speaker::App, "Owner"));
    write_export(client, "sbx_test".into(), file.clone(), Arc::default());
    assert_eq!(std::fs::read(file).unwrap(), b"an earlier verified export");
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
}

#[test]
fn export_publishes_only_a_complete_file_before_acknowledging_it() {
    use kuvo_box::local::{LocalServer, Speaker};
    use std::io::{BufRead, BufReader};
    for (length, expected) in [("Content-Length: 4\r\n", "data"), ("Content-Length: 5\r\n", "old"), ("", "old"), ("Content-Length: 4\r\n", "old")] {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("Sandbox.tar");
        std::fs::write(&file, "old").unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = BoxClient::new(LocalServer::new(listener.local_addr().unwrap().port(), "fixture", Speaker::App, "Owner"));
        let published = file.clone();
        let held: Arc<Mutex<Publication>> = Arc::default();
        let cancel = held.clone();
        let server = std::thread::spawn(move || {
            let receive = |route: &str| {
                let (socket, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&socket);
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                assert!(request.starts_with(route));
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" { break; }
                }
                socket
            };
            // BoxClient always asks about compatibility on its first call.
            let mut info = receive("GET /kuvo/info ");
            info.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").unwrap();
            drop(info);
            let mut response = receive("GET /kuvo/account/rentals/sbx_test/export/file ");
            // Cancel wins after connecting. The complete body can still arrive from a buffer.
            if length.starts_with("Content-Length: 4") && expected == "old" {
                assert!(cancel.lock().unwrap().cancel().is_some());
            }
            write!(response, "HTTP/1.1 200 OK\r\n{length}Connection: close\r\n\r\ndata").unwrap();
            drop(response);
            if length.starts_with("Content-Length: 4") && expected == "old" {
                return std::fs::read_to_string(published).unwrap();
            }
            // The local server sees /saved but the answer is lost.
            let _ack = receive("POST /kuvo/account/rentals/sbx_test/export/saved ");
            std::fs::read_to_string(published).unwrap()
        });
        let problem = write_export(client, "sbx_test".into(), file.clone(), held);
        assert_eq!(server.join().unwrap(), expected);
        assert_eq!(std::fs::read_to_string(file).unwrap(), expected);
        if expected == "data" { assert!(problem.is_some()); }
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }
}

/// Cancel: its box forgets the export and stops sending; the part written here is removed.
pub fn cancel(client: BoxClient, id: String, cx: &mut App) {
    let closer = if let Some(running) = Exports::get(cx).running.get(&id) {
        let mut state = running.closer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(*state, Publication::Published) { return; }
        state.cancel()
    } else { None };
    cx.background_executor()
        .spawn(async move {
            if let Some(closer) = closer { closer.close(); }
            let _ = client.cancel_export(&id);
        })
        .detach();
}

impl ComputersView {
    /// The banner of a sandbox whose plan ended: when it deletes, said whole, then how its export
    /// stands (or Export Data), and Resubscribe where its box offers it.
    pub(super) fn ended_card(&mut self, rental: String, banner: Banner, export: Option<Export>, here: bool, saving: bool, first: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let writing = Exports::running(&rental, cx);
        let client = self.client.clone();
        let button = |key: &str, label: String| Button::new(SharedString::from(format!("sandbox-ended-{key}")), label).outlined().size(ButtonSize::Row);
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
        if let Some(label) = banner.billing_label.clone() {
            let id = rental.clone();
            actions.push(div().debug_selector(|| "sandbox-billing".into()).child(button("billing", label).on_click(cx.listener(move |this, _, _, cx| this.open_billing(id.clone(), cx)))).into_any_element());
        }
        if let Some(label) = banner.resubscribe_label.clone() {
            let id = rental.clone();
            actions.push(div().debug_selector(|| "sandbox-resubscribe".into()).child(button("resubscribe", label).on_click(cx.listener(move |this, _, _, cx| this.resubscribe(id.clone(), cx)))).into_any_element());
        }
        let note = (!here || banner.export_label.is_none()).then(|| banner.export_note.clone()).flatten();
        // Why the last try didn't begin, until the next.
        let problem = (!writing && !matches!(state, Some("exporting" | "verifying"))).then(|| Exports::problem(&rental, cx)).flatten();
        let notice = ListRow::new("sandbox-ended", banner.title)
            .wrap_title()
            .status_mark(if saving { spinner("sandbox-saving", IconSize::Nav, c.icon).into_any_element() } else { Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning).into_any_element() })
            .in_card(first, true);
        let notice = match note {
            Some(note) => notice.below(div().debug_selector(|| "sandbox-export-note".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(note)),
            None => notice,
        };
        // (One row, one height: how the export stands, or why the last try didn't begin, then its
        // actions.)
        let notice = if problem.is_some() || words.is_some() || !actions.is_empty() {
            notice.below(
                div()
                    .h(ButtonSize::Row.height())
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
        } else {
            notice
        };
        notice.into_any_element()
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
