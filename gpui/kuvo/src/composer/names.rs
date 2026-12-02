//! Every attachment named in the words by its file name (#5269): "Compare [shot.png] with
//! [crash.log]". Its box names it as it's added (`reference`, a second "notes.md" being "notes
//! (2).md"), the name goes where you're writing, drawn as a chip one Backspace takes with its file,
//! and the agent reads the same names beside the files. A message from before, taken back to
//! edit, may name its pictures "[Image 1]": each becomes its picture's name once that's known.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::Context;
use kuvo_box::attachments::{PREVIEW_FEATURE, Tile, reference_without_box};
use kuvo_box::image_names;
use kuvo_ui::text_field::{Atom, FindAtoms};

use super::{Composer, Writing, is_picture};

/// The names written here: every one ever (its place there is its chip's key, so a chip taken
/// always says which), and those whose files are attached now (only those are chips).
#[derive(Default)]
pub(super) struct Names {
    ever: Vec<String>,
    now: Vec<String>,
}

impl Names {
    fn key(&mut self, name: &str) -> usize {
        match self.ever.iter().position(|each| each == name) {
            Some(at) => at,
            None => {
                self.ever.push(name.to_owned());
                self.ever.len() - 1
            }
        }
    }
}

/// The attachments' names in a field, as chips: " crash.log " in "[crash.log]"'s place.
pub(super) fn name_atoms(names: Rc<RefCell<Names>>) -> FindAtoms {
    Rc::new(move |text: &str| {
        let mut names = names.borrow_mut();
        let now = names.now.clone();
        let mut found: Vec<Atom> = Vec::new();
        for name in now {
            let written = format!("[{name}]");
            let key = names.key(&name);
            for (at, _) in text.match_indices(&written) {
                found.push(Atom { range: at..at + written.len(), shown: format!(" {name} "), key });
            }
        }
        found.sort_by_key(|atom| atom.range.start);
        let mut kept: Vec<Atom> = Vec::with_capacity(found.len());
        for atom in found {
            if kept.last().is_none_or(|last| last.range.end <= atom.range.start) {
                kept.push(atom);
            }
        }
        kept
    })
}

/// `text` without `name`'s mentions ("[name]"), and a space each leaves behind.
pub(super) fn without_name(text: &str, name: &str) -> String {
    let written = format!("[{name}]");
    let mut text = text.to_owned();
    while let Some(at) = text.find(&written) {
        let mut range = at..at + written.len();
        // The space after it goes with it; else, the one before it (at the message's end).
        if text[range.end..].starts_with(' ') {
            range.end += 1;
        } else if range.start > 0 && text[..range.start].ends_with(' ') {
            range.start -= 1;
        }
        text.replace_range(range, "");
    }
    text
}

/// A file's own name.
fn own_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "attachment".into())
}

impl Composer {
    /// The box that has the files attached here: this computer's.
    pub(super) fn preview_client(&self) -> kuvo_box::BoxClient {
        self.delivery_box.as_ref().map_or(&self.home, |delivery| &delivery.client).clone()
    }

    /// Every name written now, for the next one to be named past.
    fn taken(&self) -> Vec<String> {
        self.references.iter().map(|(_, name)| name.clone()).collect()
    }

    /// The name `path` is written as, once it's named.
    pub fn reference(&self, path: &Path) -> Option<&str> {
        self.references.iter().find(|(each, _)| each == path).map(|(_, name)| name.as_str())
    }

    /// `paths` just attached: each named at once (its own name, a number past one taken; one
    /// coming back under a name its words already write, that name where it's free), then as its
    /// box names it and shown as its tile says. Their names are written where you're writing
    /// (`into`); files that come back with their words (`None`) are named in those already, but
    /// for a message from before, whose "[Image N]" names become its pictures' names.
    pub(super) fn read_tiles(&mut self, paths: Vec<PathBuf>, into: Option<Writing>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        // (Named at once, so one sent before its box answers goes under a name of its own.)
        let before = self.taken();
        let mut taken = before.clone();
        let mut kept: Vec<PathBuf> = Vec::new();
        for path in &paths {
            let wanted = self.wanted.iter().rev().find(|(each, _)| each == path).map(|(_, name)| name.clone()).filter(|name| !taken.contains(name));
            if wanted.is_some() {
                kept.push(path.clone());
            }
            let name = wanted.unwrap_or_else(|| reference_without_box(&own_name(path), &taken));
            taken.push(name.clone());
            self.references.retain(|(each, _)| each != path);
            self.references.push((path.clone(), name));
        }
        self.wanted.retain(|(each, _)| !paths.contains(each));
        self.sync_names();
        let client = self.preview_client();
        // COMPAT: a box before `file.preview` names nothing and makes no previews; the names made
        // here stand. Goes once every box says `file.preview`.
        if !client.advertises(PREVIEW_FEATURE) {
            let named = paths.into_iter().map(|path| (path, None)).collect();
            return self.named_now(named, Vec::new(), into, &client, cx);
        }
        let generation = self.attachment_generation;
        let asked = client.clone();
        self.spawn(
            cx,
            move || {
                let mut taken = before;
                paths
                    .into_iter()
                    .map(|path| {
                        let tile = asked.attachment_tile(&path, &taken).ok();
                        let name = tile.as_ref().and_then(|tile| tile.reference.clone()).unwrap_or_else(|| reference_without_box(&own_name(&path), &taken));
                        taken.push(name.clone());
                        (path, tile.map(|tile| (name, tile)))
                    })
                    .collect::<Vec<_>>()
            },
            move |this, named, cx| {
                if this.attachment_generation == generation {
                    this.named_now(named, kept, into, &client, cx);
                }
            },
        );
    }

    /// What `paths`' box said of each (its name, its tile), taken in: its name in place of the
    /// one it had meanwhile (but a name kept from its words, `kept`), written into `into`.
    fn named_now(&mut self, named: Vec<(PathBuf, Option<(String, Tile)>)>, kept: Vec<PathBuf>, into: Option<Writing>, client: &kuvo_box::BoxClient, cx: &mut Context<Self>) {
        let mut written = Vec::new();
        let mut batch = Vec::new();
        for (path, said) in named {
            // (Taken off meanwhile: not named.)
            if !self.attached.contains(&path) && !self.reply_attached().contains(&path) {
                continue;
            }
            if let Some((name, tile)) = said {
                self.previews.update(cx, |previews, cx| previews.take(path.clone(), tile, client, cx));
                // (Two asks crossing can name two files alike: the later keeps the name it has.)
                let free = !self.references.iter().any(|(each, written)| *written == name && *each != path);
                if !kept.contains(&path) && free {
                    self.references.retain(|(each, _)| *each != path);
                    self.references.push((path.clone(), name));
                }
            }
            if let Some(name) = self.reference(&path) {
                written.push(format!("[{name}]"));
            }
            batch.push(path);
        }
        self.sync_names();
        match into {
            Some(Writing::Message) if !written.is_empty() => {
                self.field.update(cx, |field, cx| field.write(&written.join(" "), cx));
            }
            Some(Writing::Reply(id)) if !written.is_empty() => {
                if let Some(field) = self.reply.as_ref().filter(|reply| reply.id == id).map(|reply| reply.field.clone()) {
                    field.update(cx, |field, cx| field.write(&written.join(" "), cx));
                }
            }
            _ => self.name_the_numbered(&batch, cx),
        }
        cx.notify();
    }

    /// The names whose files are attached now are the chips; those of files gone let go.
    pub(super) fn sync_names(&mut self) {
        let here: Vec<PathBuf> = self.attached.iter().chain(self.reply_attached()).cloned().collect();
        self.references.retain(|(path, _)| here.contains(path));
        let mut names = self.names.borrow_mut();
        names.now = self.references.iter().map(|(_, name)| name.clone()).collect();
        for (_, name) in &self.references {
            names.key(name);
        }
    }

    /// A message from before names its pictures "[Image 1]", "[Image 2]": each the name of the
    /// picture it means among those that came back with it (`batch`, in its order).
    /// COMPAT: messages kept from before #5269; goes once no box keeps one.
    fn name_the_numbered(&mut self, batch: &[PathBuf], cx: &mut Context<Self>) {
        let pictures: Vec<Option<String>> = batch.iter().filter(|path| is_picture(path)).map(|path| self.reference(path).map(str::to_owned)).collect();
        if pictures.is_empty() {
            return;
        }
        let renamed = |text: &str| {
            let mut text = text.to_owned();
            for (range, number) in image_names::find(&text).into_iter().rev() {
                if let Some(Some(name)) = pictures.get(number - 1) {
                    text.replace_range(range, &format!("[{name}]"));
                }
            }
            text
        };
        let (now, words) = {
            let text = self.field.read(cx).text();
            (text.to_owned(), renamed(text))
        };
        if words != now {
            self.field.update(cx, |field, cx| field.rewrite(words, cx));
        }
        for quote in &mut self.quotes {
            quote.response = renamed(&quote.response);
        }
    }

    /// Chips taken out of the words (Backspace, a cut), by their keys: each one's file let go,
    /// and its name out of everything else that's written.
    pub(super) fn forget_named(&mut self, keys: &[usize], cx: &mut Context<Self>) {
        let gone: Vec<String> = {
            let names = self.names.borrow();
            keys.iter().filter_map(|key| names.ever.get(*key).cloned()).collect()
        };
        for name in gone {
            let Some(path) = self.references.iter().find(|(_, each)| *each == name).map(|(path, _)| path.clone()) else { continue };
            self.attached.retain(|each| *each != path);
            if let Some(reply) = self.reply.as_mut() {
                reply.attached.retain(|each| *each != path);
            }
            self.unname(&name, cx);
        }
        cx.notify();
    }

    /// `name`'s file gone: its name out of the words (the field's, the reply's, the quotes'). The
    /// caret stays where it was.
    pub(super) fn unname(&mut self, name: &str, cx: &mut Context<Self>) {
        self.sync_names();
        for field in std::iter::once(self.field.clone()).chain(self.reply.as_ref().map(|reply| reply.field.clone())) {
            let (now, words) = {
                let text = field.read(cx).text();
                (text.to_owned(), without_name(text, name))
            };
            if words != now {
                field.update(cx, |field, cx| field.rewrite(words, cx));
            }
        }
        for quote in &mut self.quotes {
            quote.response = without_name(&quote.response, name);
        }
    }

    /// The names a quote's reply writes of what's attached.
    pub(super) fn names_in(&self, text: &str) -> Vec<String> {
        self.references.iter().filter(|(_, name)| text.contains(&format!("[{name}]"))).map(|(_, name)| name.clone()).collect()
    }

    /// What's attached here, with the names they're written as, for sending: each file named so.
    pub(super) fn sent_names(&self, files: &[PathBuf]) -> Vec<(PathBuf, String)> {
        self.references.iter().filter(|(path, _)| files.contains(path)).cloned().collect()
    }
}

/// Files as they go, each named as it's written in the words. (A picture made smaller to go to
/// another computer goes as a JPEG under that name too: its address says its type, and the agent
/// reads the name the words say.)
pub(super) fn named_files(mut files: Vec<kuvo_box::parts::File>, paths: &[PathBuf], names: &[(PathBuf, String)]) -> Vec<kuvo_box::parts::File> {
    for (file, path) in files.iter_mut().zip(paths) {
        if let Some((_, name)) = names.iter().find(|(each, _)| each == path) {
            file.name = Some(name.clone());
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_goes_with_the_space_after_it_else_the_one_before() {
        assert_eq!(without_name("Compare [a.png] with [crash.log]", "a.png"), "Compare with [crash.log]");
        assert_eq!(without_name("Compare [a.png] with [crash.log]", "crash.log"), "Compare [a.png] with");
        assert_eq!(without_name("[a.png][a.png] x", "a.png"), "x");
    }

    #[test]
    fn names_are_chips_for_files_attached_now_with_keys_that_stay() {
        let names = Rc::new(RefCell::new(Names::default()));
        names.borrow_mut().now = vec!["crash.log".into(), "a b.png".into()];
        let find = name_atoms(names.clone());
        let atoms = find("See [a b.png] and [crash.log] [gone.md]");
        assert_eq!(atoms.iter().map(|atom| (atom.range.clone(), atom.shown.as_str(), atom.key)).collect::<Vec<_>>(), [(4..13, " a b.png ", 1), (18..29, " crash.log ", 0)]);
        // A name let go keeps its key for the others.
        names.borrow_mut().now = vec!["a b.png".into()];
        assert_eq!(find("[a b.png]")[0].key, 1);
    }
}
