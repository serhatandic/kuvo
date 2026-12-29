//! A rented sandbox whose plan ended: its page, with Resubscribe and Export Data where its box
//! offers them, and its export to a file the user picks.
//!
//! Every word is its box's (`computers[].sandbox.banner.page` and `.export`), and so are the export's
//! bytes, size and verification: this app opens the native Save dialog, writes what the box streams
//! to the picked file, syncs it and says how many bytes it saved; its box says whether that's the
//! whole export, verified. A file that didn't save whole is removed (the stream can't resume).
//! The export runs here, apart from any page, so it goes on while the user looks elsewhere.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gpui::{AnyElement, App, Context, Global, InteractiveElement as _, IntoElement, ParentElement, Styled, Task, div, prelude::FluentBuilder as _, px};
use kuvo_box::BoxClient;
use kuvo_box::plans::{EndedDoes, EndedExport, EndedPage, Export, SleepingBot};
use kuvo_box::transport::Closer;
use kuvo_ui::{
    ActiveTheme, StyledType, TypeSize,
    bot::State,
    button::{Button, ButtonSize},
    marks::{AvatarFrame, AvatarSize},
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

/// The page's most: what's said of it stays easy to read on a wide window.
const SAID: gpui::Pixels = px(460.);

impl ComputersView {
    /// The page of a sandbox whose plan ended: the bots asleep on it, what's kept and until when, its
    /// one strong button, and its export, which says how it goes in its button's own place.
    pub(super) fn ended_page(&mut self, rental: String, file_name: String, page: EndedPage, export: Option<Export>, here: bool, paying: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        // (In a low window the gaps are smaller, so its button shows without scrolling.)
        let under = if self.low { space::S4 } else { space::S6 };
        let strong = page.button.map(|button| {
            let (id, does) = (rental.clone(), button.does);
            let selector = match does { EndedDoes::Resubscribe => "sandbox-resubscribe", EndedDoes::Billing => "sandbox-billing" };
            let press = Button::new(selector, button.label).primary().disabled(!button.ready).loading(paying && does == EndedDoes::Billing).on_click(cx.listener(move |this, _, _, cx| match does {
                EndedDoes::Resubscribe => this.resubscribe(id.clone(), cx),
                EndedDoes::Billing => this.open_billing(id.clone(), cx),
            }));
            div().pt(under).debug_selector(|| selector.into()).child(press)
        });
        let alone = strong.is_none();
        let count = page.bot_count.unwrap_or_default().max(page.bots.len());
        let export = self.ended_export(rental, file_name, page.export.filter(|_| here), page.note, export, alone, here, cx);
        div()
            .debug_selector(|| "sandbox-ended".into())
            .pt(if self.low { space::S4 } else { space::S10 })
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .child(asleep(page.bots, count, cx))
            .child(div().debug_selector(|| "sandbox-ended-title".into()).pt(if self.low { space::S4 } else { space::S8 }).max_w_full().line_clamp(2).text_ellipsis().text_center().text_ui(TypeSize::Title).medium().text_color(c.text).child(page.title))
            .when(!page.words.is_empty(), |page_| page_.child(div().debug_selector(|| "sandbox-ended-words".into()).pt(space::S2).max_w(SAID).text_center().text_ui(TypeSize::Body).text_color(c.text_muted).child(page.words)))
            .children(strong)
            .children(export.map(|export| div().pt(if alone { under } else { space::S3 }).max_w(SAID).child(export)))
            .into_any_element()
    }

    /// Export Data; once pressed, how the export goes, in its place; or why there's none here.
    /// `alone`: it's the one thing left to do.
    #[allow(clippy::too_many_arguments)]
    fn ended_export(&mut self, rental: String, file_name: String, offered: Option<EndedExport>, note: Option<String>, export: Option<Export>, alone: bool, here: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let writing = Exports::running(&rental, cx);
        let client = self.client.clone();
        let said = |selector: &'static str, words: String, color| div().debug_selector(move || selector.into()).min_w_0().text_ui(TypeSize::Small).text_color(color).child(words);
        let button = |selector: &'static str, label: String| Button::new(selector, label).size(ButtonSize::Row);
        // (At least one button high in every state, so nothing on the page moves. In a narrow window
        // its button goes under long words.)
        let row = |parts: Vec<AnyElement>| Some(div().min_h(ButtonSize::Row.height()).flex().flex_wrap().items_center().justify_center().gap_x(space::S3).gap_y(space::S1).children(parts).into_any_element());
        let placed = |selector: &'static str, button: Button| div().flex_none().debug_selector(move || selector.into()).child(button).into_any_element();
        let state = export.as_ref().map(|export| export.state.clone());
        let state = state.as_deref();
        // Why the last try didn't begin, until the next.
        let problem = (!writing && !matches!(state, Some("exporting" | "verifying"))).then(|| Exports::problem(&rental, cx)).flatten();
        let again = |label: String, cx: &mut Context<Self>| {
            let (client, id, name) = (client.clone(), rental.clone(), file_name.clone());
            placed("sandbox-export-retry", button("sandbox-export-retry", label).outlined().disabled(writing).on_click(cx.listener(move |_, _, _, cx| export_from(client.clone(), id.clone(), name.clone(), true, cx))))
        };
        match (state, export) {
            (Some("exporting" | "verifying"), Some(export)) => {
                let mut parts = vec![said("sandbox-export-words", export.words.clone(), c.text_muted).into_any_element()];
                parts.extend(export.fraction().filter(|_| export.state == "exporting").map(|fraction| div().flex_none().child(super::progress_bar(fraction, px(72.), cx)).into_any_element()));
                if let Some(label) = export.cancel_label {
                    let (client, id) = (client.clone(), rental.clone());
                    parts.push(placed("sandbox-export-cancel", button("sandbox-export-cancel", label).ghost().on_click(cx.listener(move |_, _, _, cx| cancel(client.clone(), id.clone(), cx)))));
                }
                return row(parts);
            }
            (Some("saved"), Some(export)) if problem.is_none() => {
                let mut parts = vec![said("sandbox-export-words", export.words.clone(), c.text_muted).into_any_element()];
                if let (Some(label), Some(path)) = (export.reveal_label, export.path) {
                    let (client, id) = (client.clone(), rental.clone());
                    parts.push(placed("sandbox-export-reveal", button("sandbox-export-reveal", label).outlined().on_click(cx.listener(move |_, _, _, cx| {
                        let path = std::path::Path::new(&path);
                        // (Moved or deleted since: Export Data is offered again.)
                        if path.exists() { cx.reveal_path(path) } else { cancel(client.clone(), id.clone(), cx) }
                    }))));
                }
                return row(parts);
            }
            (Some("failed"), Some(export)) if problem.is_none() => {
                let mut parts = vec![said("sandbox-export-words", export.words.clone(), c.danger).into_any_element()];
                parts.extend(export.retry_label.filter(|_| here).map(|label| again(label, cx)));
                return row(parts);
            }
            _ => {}
        }
        if let Some(problem) = problem {
            return row(vec![said("sandbox-export-problem", problem, c.danger).into_any_element(), again("Try Again".into(), cx)]);
        }
        if let Some(offered) = offered {
            let (client, id, name) = (client.clone(), rental.clone(), file_name.clone());
            let press = if alone { Button::new("sandbox-export", offered.label).primary() } else { button("sandbox-export", offered.label).ghost() };
            return row(vec![placed("sandbox-export", press.disabled(writing || !offered.ready).on_click(cx.listener(move |_, _, _, cx| export_from(client.clone(), id.clone(), name.clone(), false, cx))))]);
        }
        note.and_then(|note| row(vec![said("sandbox-export-note", note, c.text_muted).text_center().into_any_element()]))
    }
}

/// The bots asleep there in one row, each over its name, standing still: as many as fit, then how
/// many more. Only those shown are drawn. Where none is known, the sandbox's own mark in their place.
fn asleep(bots: Vec<SleepingBot>, count: usize, cx: &App) -> AnyElement {
    if bots.is_empty() {
        let mark = gpui::svg().path("icons/24/cloud.svg").size(px(54.)).flex_none().text_color(cx.theme().colors.icon);
        return div().debug_selector(|| "sandbox-asleep-mark".into()).child(AvatarFrame::new(AvatarSize::Preview).tile().child(mark)).into_any_element();
    }
    let height = AvatarSize::Preview.pixels() + space::S2 + TypeSize::Small.line_height();
    // (How many fit is known once the page's width is: laid out then, in the same frame.)
    gpui::canvas(
        move |bounds, window, cx| {
            let mut row = faces_row(&bots, count, bounds.size.width, cx);
            row.layout_as_root(bounds.size.into(), window, cx);
            row.prepaint_at(bounds.origin, window, cx);
            row
        },
        |_, mut row, window, cx| row.paint(window, cx),
    )
    .w_full()
    .h(height)
    .flex_none()
    .into_any_element()
}

/// How many faces a row `width` wide shows of `count` (all of them, or one place less for how many
/// more there are: never "+1", where that one's face fits), and how wide each place may be.
fn faces_in(width: gpui::Pixels, count: usize) -> (usize, gpui::Pixels) {
    let (face, gap) = (AvatarSize::Preview.pixels(), space::S4);
    let places = (((width + gap) / (face + gap)) as usize).clamp(2, kuvo_protocol::asleep::FACES);
    let shown = if count <= places { count } else { places - 1 };
    let used = shown + usize::from(shown < count);
    (shown, ((width - gap * (used - 1) as f32) / used as f32).clamp(face, px(104.)))
}

fn faces_row(bots: &[SleepingBot], count: usize, width: gpui::Pixels, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let (shown, place) = faces_in(width, count);
    let shown = &bots[..shown.min(bots.len())];
    let more = count.saturating_sub(shown.len());
    div()
        .size_full()
        .flex()
        .items_start()
        .justify_center()
        .gap(space::S4)
        .children(shown.iter().map(|bot| {
            let frame = match &bot.look {
                Some(look) => AvatarFrame::new(AvatarSize::Preview).child(crate::bot_face::still_avatar(&bot.id, look, State::Asleep, AvatarSize::Preview.pixels())),
                None => AvatarFrame::blank(AvatarSize::Preview).edge(),
            };
            let (selector, named) = (format!("sandbox-asleep-{}", bot.id), format!("sandbox-asleep-{}-name", bot.id));
            let name = div().debug_selector(move || named).max_w_full().truncate().text_ui(TypeSize::Small).text_color(c.text_muted).child(bot.name.clone());
            div().debug_selector(move || selector).flex_none().min_w(AvatarSize::Preview.pixels()).max_w(place).flex().flex_col().items_center().gap(space::S2).child(frame).child(name)
        }))
        .children((more > 0).then(|| {
            let words = div().text_ui(TypeSize::Body).medium().text_color(c.text_muted).child(format!("+{more}"));
            div().debug_selector(move || format!("sandbox-asleep-more-{more}")).flex_none().child(AvatarFrame::new(AvatarSize::Preview).edge().child(words))
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{faces_in, px};

    #[test]
    fn a_row_never_says_one_more() {
        for width in [80., 160., 248., 336., 424., 640., 2000.] {
            for count in 1..=130 {
                let (shown, place) = faces_in(px(width), count);
                assert!(shown == count || count - shown >= 2, "{count} in {width}: {shown}");
                let places = shown + usize::from(shown < count);
                assert!(places <= 5);
                if width >= 160. {
                    assert!(place * places as f32 + px(16.) * (places - 1) as f32 <= px(width), "{count} in {width}");
                }
            }
        }
        assert_eq!((faces_in(px(640.), 100).0, faces_in(px(640.), 5).0, faces_in(px(400.), 100).0), (4, 5, 3));
    }
}

/// Export Data or Try Again on the page: written by this app, apart from the page.
fn export_from(client: BoxClient, id: String, file_name: String, again: bool, cx: &mut Context<ComputersView>) {
    export(client, id, file_name, again, cx);
    cx.notify();
}
