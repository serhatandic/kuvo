//! Remove Kuvo from this computer (#5111, `kuvo/removal`): the sheet, described by this box, and
//! the removal it starts. The box leaves your setup first (the main computer hands its role over),
//! then hands the rest to a worker outside it (`kuvo_setup::leaving`), and stops answering.

use super::*;
use futures_util::{StreamExt as _, stream};
use kuvo_setup::leaving::{self, Choice, Job, Places};
use std::path::Path;

/// The sheet's one calming line.
fn never(here: bool) -> String {
    format!("Kuvo stops {} and no longer starts by itself. Your project folders and your own coding agents are never touched.", if here { "here" } else { "there" })
}
/// How long the setup has to let this computer go before the removal gives up.
const LEAVING: Duration = Duration::from_secs(300);
const ASKS: Duration = Duration::from_secs(10);
/// How long after it last sent one of its files it's still taken to be sending them.
const COPYING: Duration = Duration::from_secs(90);

/// How a removal asked of this resident stands.
#[derive(Default)]
pub(super) struct Standing(std::sync::Mutex<Option<Option<String>>>);

impl Standing {
    /// Takes the removal for this request, at once: false where one is under way already.
    fn begin(&self) -> bool {
        let mut standing = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if matches!(*standing, Some(None)) {
            return false;
        }
        *standing = Some(None);
        true
    }

    fn set(&self, problem: Option<Option<String>>) {
        *self.0.lock().unwrap_or_else(|error| error.into_inner()) = problem;
    }

    /// None: none asked; `Some(None)`: under way; `Some(Some(problem))`: it stopped.
    fn get(&self) -> Option<Option<String>> {
        self.0.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }
}

/// A worktree in Kuvo's folder with work in it that isn't committed.
struct Dirty {
    project: String,
    worktree: String,
    files: usize,
    path: String,
}

/// What the sheet asks: on the computer itself, or from another.
fn question(name: &str, here: bool) -> String {
    if here { format!("Remove Kuvo from this {}?", kuvo_os::platform::KIND_NAME) } else { format!("Remove {name}?") }
}

/// What the sheet says (GET kuvo/removal).
pub(super) async fn describe(ctx: &Context) -> Value {
    let info = ctx.ask(Method::GET, "kuvo/info", None).await.unwrap_or_default();
    let name = info["name"].as_str().filter(|name| !name.is_empty()).unwrap_or("this computer").to_owned();
    let home = ctx.settings.home.clone();
    let shown = crate::config::shown_root(&home);
    let from_here = super::advanced::from_here(ctx);
    let places = Places::for_home(&home);
    let mut answer = json!({
        "computer": name,
        "title": question(&name, from_here),
        "line": never(from_here),
        "choices": [],
        "uncommitted": [],
        "button": "Remove",
        "done": if from_here { done_here(&name, &shown) } else { done_there(&name, &shown) },
    });
    // (Its worker gave up while this resident still runs: it's no longer under way.)
    let under_way = matches!(ctx.settings.removal.get(), Some(None));
    let stopped = leaving::failed(&home);
    if under_way && stopped.is_some() {
        ctx.settings.removal.set(None);
    }
    match ctx.settings.removal.get() {
        // (Asked again and again while it goes: said at once, nothing measured.)
        Some(None) => {
            answer["state"] = json!("removing");
            return answer;
        }
        Some(Some(problem)) => answer["problem"] = json!(problem),
        None if stopped.is_some() || leaving::asked(&home) => {
            let stopped = stopped.unwrap_or_else(|| "it stopped when Kuvo started again.".into());
            answer["problem"] = json!(format!("Removing Kuvo here didn’t finish: {stopped} Choose again to go on with it."));
        }
        None => {}
    }
    // (A rented sandbox is cancelled, from its page in Computers.)
    if leaving::rented(&home) {
        answer["why"] = json!(leaving::RENTED);
        return answer;
    }
    let Ok(places) = places else {
        answer["why"] = json!(leaving::NOT_HERE);
        return answer;
    };
    let (_, main) = setup_facts(ctx);
    if let Some(main) = main {
        match main {
            Ok(next) => answer["mainMoves"] = json!(format!("The main role moves to {next} first.")),
            Err(why) => answer["why"] = json!(why),
        }
    }
    let (dirty, unknown) = match uncommitted(ctx, &home).await {
        Ok(dirty) => (dirty, false),
        Err(()) => (Vec::new(), true),
    };
    let all_waits = unknown.then_some("Kuvo couldn’t check its worktrees here for work that isn’t committed, so nothing can be deleted yet. Try again once the coding agents are ready.");
    choices(&mut answer, &places, &shown, from_here, all_waits, &dirty).await;
    // (This Mac's app goes to the Trash last: said by the app, once it's told that it has.)
    #[cfg(target_os = "macos")]
    if from_here && places.app_goes() {
        answer["trash"] = json!({
            "keep": format!("Your sessions and bots stay in {shown}, and the app is in the Trash."),
            "all": "Everything Kuvo kept on this Mac is gone, and the app is in the Trash.",
        });
    }
    answer
}

/// The sheet's two choices, what All Data frees and why it waits where it does, and the uncommitted
/// work it would delete.
async fn choices(answer: &mut Value, places: &Places, shown: &str, here: bool, all_waits: Option<&str>, dirty: &[Dirty]) {
    let measured = sizes::kept(&places.home).filter(|sizes| now() - sizes.at < 86_400_000).map(|sizes| sizes.home);
    let facts = {
        let places = places.clone();
        tokio::task::spawn_blocking(move || leaving::facts(&places, measured)).await.unwrap_or_default()
    };
    let (its, again, there) = if here { ("your", "Install Kuvo again", "here") } else { ("its", "Add it again", "there") };
    let mut all = json!({"id": "all", "title": "Delete everything",
        "line": "Sessions, bots, settings, the Vault, sign-ins and the worktrees Kuvo made are gone for good.",
        "size": leaving::size_words(facts.bytes)});
    #[cfg(target_os = "macos")]
    if let Some(kept) = earlier_data(places) {
        all["line"] = json!(format!("{} The earlier Kuvo Code’s data goes too, in {kept}.", all["line"].as_str().unwrap_or_default()));
    }
    if let Some(why) = all_waits {
        all["why"] = json!(why);
    }
    answer["choices"] = json!([
        {"id": "keep", "title": if here { "Keep my sessions and bots" } else { "Keep its sessions and bots" },
            "line": format!("They stay in {shown}, with {its} settings and Vault. {again} and they’re back; accounts you added {there} need signing in again.")},
        all,
    ]);
    if !dirty.is_empty() {
        let n = dirty.len();
        answer["discard"] = json!(format!("Permanently delete uncommitted changes in {n} {}", if n == 1 { "worktree" } else { "worktrees" }));
        answer["uncommitted"] = json!(dirty.iter().map(|tree| json!({
            "project": tree.project, "worktree": tree.worktree, "files": tree.files, "path": tree.path,
            "line": format!("{} · {} · {} {}", tree.project, tree.worktree, tree.files, if tree.files == 1 { "file" } else { "files" }),
        })).collect::<Vec<_>>());
    }
}

/// An earlier Kuvo Code's own folder, which goes with everything else.
#[cfg(target_os = "macos")]
fn earlier_data(places: &Places) -> Option<String> {
    let folder = places.mac_folders().into_iter().find(|folder| folder.parent().is_some_and(|parent| parent.ends_with("Application Support")))?;
    kuvo_move::mac::fresh::earlier_data(&folder, &places.account)
}

/// What's said once each choice is done, where the app is on this computer: it sees Kuvo stop.
fn done_here(name: &str, shown: &str) -> Value {
    json!({
        "keep": {"title": format!("Kuvo was removed from {name}"), "line": format!("Your sessions and bots stay in {shown}.")},
        "all": {"title": format!("Kuvo was removed from {name}"), "line": format!("Everything Kuvo kept on this {} is gone.", kuvo_os::platform::KIND_NAME)},
    })
}

/// The same asked from another computer, which sees this one leave your setup and stop answering.
fn done_there(name: &str, shown: &str) -> Value {
    json!({
        "keep": {"title": format!("{name} left your setup"), "line": format!("Kuvo stopped on {name} for good. Its sessions and bots stay in {shown} there.")},
        "all": {"title": format!("{name} left your setup"), "line": format!("Kuvo stopped on {name}, and everything it kept there is being deleted.")},
    })
}

/// Starts the removal (POST kuvo/removal): checked against what the sheet says now, then the
/// setup lets this computer go and the worker takes over, after this answers.
pub(super) async fn remove(ctx: &Context, body: &Value) -> Result<Value, Refusal> {
    let choice: Choice = serde_json::from_value(body["choice"].clone()).map_err(|_| bad("Choose whether to keep your sessions and bots."))?;
    let sheet = describe(ctx).await;
    if let Some(why) = refusal(&sheet, choice, body["discard"].as_u64()) {
        return Err(refused(StatusCode::CONFLICT, why));
    }
    let name = sheet["computer"].as_str().unwrap_or("this computer").to_owned();
    // (The last one's reason goes before this one begins, so it's never read as this one's.)
    leaving::forget_failed(&ctx.settings.home);
    if !ctx.settings.removal.begin() {
        return Err(refused(StatusCode::CONFLICT, "Kuvo is being removed from this computer already."));
    }
    // (Noted before the setup is left: a Mac applies its own unlink while it's there, and a start
    // after a restart says the removal stopped.)
    if let Err(error) = leaving::note_asked(&ctx.settings.home, Some(choice)) {
        ctx.settings.removal.set(None);
        return Err(refused(StatusCode::INTERNAL_SERVER_ERROR, format!("Kuvo couldn’t start removing itself: {}", leaving::told(&error))));
    }
    let others = setup_facts(ctx).0;
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let result = carry_out(&ctx, choice).await;
        if let Err(problem) = result {
            let _ = leaving::note_asked(&ctx.settings.home, None);
            ctx.settings.removal.set(Some(Some(problem)));
        }
    });
    let line = if others {
        format!("{name} leaves your setup first. Then Kuvo stops on {name} and its files go as you chose.")
    } else {
        format!("Kuvo stops on {name}, and its files go as you chose.")
    };
    Ok(json!({"state": "removing", "title": format!("Removing Kuvo from {name}…"), "line": line}))
}

/// Why a removal asked so can't go, as the sheet says now (none: it can): one under way, one
/// that can't be done here, a choice that can't, or All Data without the uncommitted work it
/// would delete confirmed (`discard`, how many worktrees the client was shown).
pub fn refusal(sheet: &Value, choice: Choice, discard: Option<u64>) -> Option<String> {
    if sheet["state"] == "removing" {
        return Some("Kuvo is being removed from this computer already.".into());
    }
    if let Some(why) = sheet["why"].as_str() {
        return Some(why.into());
    }
    let id = if choice == Choice::Keep { "keep" } else { "all" };
    let picked = sheet["choices"].as_array().into_iter().flatten().find(|each| each["id"] == id);
    if let Some(why) = picked.and_then(|each| each["why"].as_str()) {
        return Some(why.into());
    }
    let dirty = sheet["uncommitted"].as_array().map_or(0, Vec::len) as u64;
    if choice == Choice::All && dirty > 0 && discard != Some(dirty) {
        let confirm = sheet["discard"].as_str().unwrap_or("Confirm deleting the uncommitted changes");
        return Some(format!("{confirm} first: uncommitted changes would be lost."));
    }
    None
}

/// The setup lets this computer go, then the removal worker starts.
async fn carry_out(ctx: &Context, choice: Choice) -> Result<(), String> {
    let home = ctx.settings.home.clone();
    let backup = None;
    let left_setup = setup_facts(ctx).0;
    leave_setup(ctx).await?;
    let job = Job { choice, after: std::process::id(), backup, left_setup, format_version: 1 };
    leaving::hand_over(&home, &job).map_err(|error| format!("Kuvo couldn’t start removing itself: {}", leaving::told(&error)))
}

/// This computer out of your setup: the main computer's role handed over first, then it's
/// unlinked as any computer is, and this waits until the setup has let it go.
async fn leave_setup(ctx: &Context) -> Result<(), String> {
    let (others, _) = setup_facts(ctx);
    if !others {
        return Ok(());
    }
    let computers = match ctx.ask(Method::GET, "kuvo/computers", None).await {
        Ok(computers) => computers,
        Err(refusal) => return Err(super::pages::said(refusal, "Your computers couldn’t be read.").await),
    };
    let key = computers["computers"].as_array().into_iter().flatten()
        .find(|computer| computer["here"] == true)
        .and_then(|computer| computer["key"].as_str())
        .ok_or("This computer isn’t in its own list of computers.")?
        .to_owned();
    let route = format!("kuvo/computers/{key}/unlink");
    let setup = ctx.settings.setup.queue_setup().map(|setup| setup.id);
    if let Err(refusal) = ctx.ask(Method::POST, &route, Some(json!({}))).await {
        return Err(super::pages::said(refusal, "Your setup didn’t let this computer go.").await);
    }
    let deadline = tokio::time::Instant::now() + LEAVING;
    let mut asks = tokio::time::Instant::now() + ASKS;
    while let (true, takes_over) = setup_facts(ctx) {
        // (Files that only this computer has may turn out not to come: the main says so when asked.)
        if takes_over.is_none() && tokio::time::Instant::now() >= asks {
            if let Err(refusal) = ctx.ask(Method::POST, &route, Some(json!({"setup": setup}))).await
                && let Some(words) = super::pages::lost_files(refusal).await
            {
                return Err(words);
            }
            asks = tokio::time::Instant::now() + ASKS;
        }
        // (The main computer may still be copying files that only this one has.)
        let copying = ctx.settings.setup.last_file_sent().is_some_and(|at| at.elapsed() < COPYING);
        if tokio::time::Instant::now() >= deadline && !copying {
            return Err("Your other computers haven’t let this one go yet, so nothing was removed. Try again once they’re online.".into());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(())
}

/// Whether this computer has others in its setup, and where it's their main computer, who takes
/// its role (or why none can).
fn setup_facts(ctx: &Context) -> (bool, Option<Result<String, String>>) {
    let listing = ctx.settings.setup.computers_listing();
    // (Still in it: listed among its computers, beside another.)
    let Some(setup) = listing.manage.setup.as_ref().filter(|setup| setup.boxes.len() > 1 && setup.boxes.iter().any(|each| here(ctx).as_deref() == Some(each.key.as_str()))) else {
        return (false, None);
    };
    if !setup.main_here {
        return (true, None);
    }
    let now = kuvo_store::now_ms() as kuvo_peers::reach::Millis;
    let next = kuvo_peers::manage::next_main(setup, &ctx.settings.peers.view(), &setup.primary, now)
        .map(|next| next.name.clone())
        .ok_or_else(|| kuvo_peers::manage::PRIMARY_UNLINK.to_owned());
    (true, Some(next))
}

/// This computer's key in its setup.
fn here(ctx: &Context) -> Option<String> {
    ctx.settings.peers.view().roster.here.map(|key| kuvo_wire::keys::encode(&key))
}

/// Kuvo's worktrees on this computer with work that isn't committed (only those in its folder,
/// which All Data erases: those the list names, and any other folder there git calls a worktree;
/// and those put away), with how many files each has. Err: they couldn't be read, so it isn't known.
async fn uncommitted(ctx: &Context, home: &Path) -> Result<Vec<Dirty>, ()> {
    let listed = ctx.ask(Method::GET, "kuvo/worktrees?sizes=0", None).await.map_err(|_| ())?;
    let trees = listed["worktrees"].as_array().ok_or(())?;
    let trees = trees.iter()
        .filter_map(|tree| Some((Path::new(tree["path"].as_str()?).canonicalize().ok()?, tree["projectName"].as_str().unwrap_or_default().to_owned(), tree["uncommitted"] == false)))
        .collect();
    let mut found = changed_worktrees(home, trees).await;
    found.extend(put_away(home).await?);
    Ok(found)
}

/// Those that are put away with work that isn't committed: what was kept of it goes too.
async fn put_away(home: &Path) -> Result<Vec<Dirty>, ()> {
    let named = |path: &Path| path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
    let trees = crate::git::worktrees::look::unsaved(home, |_| true).await.map_err(|_| ())?;
    Ok(trees.into_iter().map(|tree| Dirty {
        project: named(&tree.project),
        worktree: named(&tree.root),
        files: tree.files,
        path: tree.root.to_string_lossy().into_owned(),
    }).collect())
}

/// The worktrees in Kuvo's folder with work that isn't committed: those `known` (each with its
/// project's name, and whether it's known to have none), and any other folder there git calls one.
async fn changed_worktrees(home: &Path, known: Vec<(PathBuf, String, bool)>) -> Vec<Dirty> {
    let home = home.canonicalize().unwrap_or_else(|_| home.to_owned());
    let mut found: Vec<_> = known.into_iter().filter(|(path, _, _)| path.starts_with(&home)).collect();
    let root = home.join("data/opencode/worktree");
    for project in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        for tree in std::fs::read_dir(project.path()).into_iter().flatten().flatten() {
            let path = tree.path().canonicalize().unwrap_or_else(|_| tree.path());
            if !path.join(".git").exists() || found.iter().any(|(known, _, _)| *known == path) {
                continue;
            }
            // (Named after its repository, from git's note in its `.git` file.)
            let project = std::fs::read_to_string(path.join(".git")).ok()
                .and_then(|text| text.trim().strip_prefix("gitdir:").map(|git| PathBuf::from(git.trim())))
                .and_then(|git| git.ancestors().nth(3).and_then(Path::file_name).map(|name| name.to_string_lossy().into_owned()))
                .unwrap_or_default();
            found.push((path, project, false));
        }
    }
    stream::iter(found.into_iter().filter(|(_, _, clean)| !clean)).map(|(path, project, _)| async move {
        // (Not known: counted as one, so it's still listed.)
        let files = changed_files(&path).await.unwrap_or(1);
        let worktree = path.file_name()?.to_string_lossy().into_owned();
        (files > 0).then(|| Dirty { project, worktree, files, path: path.to_string_lossy().into_owned() })
    }).buffered(crate::git::worktrees::AT_ONCE).filter_map(std::future::ready).collect().await
}

/// How many files git counts changed or new in `folder`, run as the box runs git by itself: no
/// program the repository's own settings name is started.
async fn changed_files(folder: &Path) -> Option<usize> {
    let args = ["status", "--porcelain", "--untracked-files=normal"];
    let out = crate::git::safe::run(folder, &args, crate::git::safe::Intent::Own, &[], Duration::from_secs(300)).await.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).lines().filter(|line| !line.is_empty()).count())
}

use kuvo_store::now_ms as now;

/// The same sheet where this computer's Kuvo isn't running to describe it: an uninstall still says
/// what it does, and asks before uncommitted work goes (`kuvo-box uninstall-windows`).
pub mod while_stopped {
    use super::*;

    pub use super::refusal;

    /// What removing the stopped Kuvo in `home` does. `only_app`: no Kuvo was set up there, so
    /// there's only the app to take away; `unfinished`: and what an All Data that was cut short left.
    pub async fn describe(home: &Path, only_app: bool, unfinished: bool) -> Value {
        let name = hostname::get().ok().map(|name| name.to_string_lossy().into_owned()).filter(|name| !name.is_empty()).unwrap_or_else(|| "this computer".into());
        let shown = crate::config::shown_root(home);
        let mut answer = json!({
            "computer": name,
            "title": question(&name, true),
            "line": never(true),
            "choices": [],
            "uncommitted": [],
            "button": "Remove",
            "done": done_here(&name, &shown),
        });
        if only_app {
            let line = if unfinished {
                "Finishes the removal that was cut short: erases what’s left of Kuvo’s data, and removes the app.".to_owned()
            } else {
                format!("Removes the app. Kuvo keeps nothing else on this {}.", kuvo_os::platform::KIND_NAME)
            };
            answer["choices"] = json!([{"id": "all", "title": "Remove Kuvo", "line": line}]);
            return answer;
        }
        let places = match Places::for_home(home) {
            Ok(places) => places,
            Err(_) => {
                answer["why"] = json!(leaving::NOT_HERE);
                return answer;
            }
        };
        if let Some(stopped) = leaving::failed(home) {
            answer["problem"] = json!(format!("Removing Kuvo here didn’t finish: {stopped} Choose again to go on with it."));
        }
        if leaving::in_a_setup(home) {
            answer["line"] = json!(format!("{} Kuvo isn’t running here, so your other computers aren’t told: remove {name} from their Computers afterwards.", never(true)));
        }
        let mut dirty = changed_worktrees(home, Vec::new()).await;
        let kept = put_away(home).await;
        let all_waits = kept.is_err().then_some("Kuvo couldn’t read which worktrees are put away here, so nothing can be deleted yet.");
        dirty.extend(kept.unwrap_or_default());
        choices(&mut answer, &places, &shown, true, all_waits, &dirty).await;
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(dirty: usize) -> Value {
        let trees: Vec<Value> = (0..dirty).map(|ix| json!({"project": "app", "worktree": format!("tree-{ix}"), "files": 3, "path": format!("/w/{ix}"), "line": "app"})).collect();
        json!({"computer": "lokum", "choices": [{"id": "keep"}, {"id": "all"}], "uncommitted": trees,
            "discard": format!("Permanently delete uncommitted changes in {dirty} worktrees")})
    }

    /// All Data deletes uncommitted work only once the client confirmed that many worktrees;
    /// Keep Data never needs it.
    #[test]
    fn all_data_with_uncommitted_work_waits_for_its_box_ticked() {
        let two = sheet(2);
        let refused = refusal(&two, Choice::All, None).unwrap();
        assert_eq!(refused, "Permanently delete uncommitted changes in 2 worktrees first: uncommitted changes would be lost.");
        // (A client shown one worktree when there are two now confirmed only that one.)
        assert!(refusal(&two, Choice::All, Some(1)).is_some());
        assert_eq!(refusal(&two, Choice::All, Some(2)), None);
        assert_eq!(refusal(&two, Choice::Keep, None), None);
        assert_eq!(refusal(&sheet(0), Choice::All, None), None);
    }

    /// One that can't be done here, or is under way already, isn't started again.
    #[test]
    fn a_removal_that_cant_be_done_is_refused_in_the_boxs_words() {
        let mut blocked = sheet(0);
        blocked["choices"][1]["why"] = json!("Choose a disk backup first.");
        assert_eq!(refusal(&blocked, Choice::All, None).as_deref(), Some("Choose a disk backup first."));
        assert_eq!(refusal(&blocked, Choice::Keep, None), None);
        let mut going = sheet(0);
        going["state"] = json!("removing");
        assert!(refusal(&going, Choice::Keep, None).unwrap().contains("already"));
        let mut here = sheet(0);
        here["why"] = json!(leaving::NOT_HERE);
        assert_eq!(refusal(&here, Choice::Keep, None).as_deref(), Some(leaving::NOT_HERE));
    }

    /// What an earlier Kuvo Code left on this Mac is named only while it's there.
    #[cfg(target_os = "macos")]
    #[test]
    fn deleting_everything_names_the_earlier_apps_folder_where_its_there() {
        let account = tempfile::tempdir().unwrap();
        let places = Places::scratch(account.path(), kuvo_os::platform::Platform::Mac).unwrap();
        let folder = account.path().join("Library/Application Support/run.kuvo.code");
        std::fs::create_dir_all(folder.join("Browser")).unwrap();
        assert_eq!(earlier_data(&places), None, "this app's own folder");
        std::fs::write(folder.join("bots.json"), "[]").unwrap();
        assert_eq!(earlier_data(&places).as_deref(), Some("~/Library/Application Support/run.kuvo.code"));
    }

    /// A rented sandbox is never removed, either choice: it's cancelled from its page.
    #[test]
    fn a_rented_sandbox_is_never_removed() {
        let home = tempfile::tempdir().unwrap();
        assert!(!leaving::rented(home.path()));
        std::fs::create_dir_all(home.path().join("run")).unwrap();
        std::fs::write(home.path().join("run/rental-broker.json"), "{}").unwrap();
        assert!(leaving::rented(home.path()), "its broker's note says it's rented");
        let mut rented = sheet(2);
        rented["why"] = json!(leaving::RENTED);
        for choice in [Choice::Keep, Choice::All] {
            assert_eq!(refusal(&rented, choice, Some(2)).as_deref(), Some(leaving::RENTED));
        }
    }
}
