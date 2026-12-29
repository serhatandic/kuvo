//! Bringing what Claude Code saved for a bot into its one memory, in scratch homes: a bot's folder
//! as Kuvo's earlier box left it (Claude Code's list and files in its `memory/`), and Claude
//! Code's folders for its workspace in two of its accounts, as the Rust box before this left them.
//! A power cut is a step not taken (each write is whole or not there).

use super::*;
use crate::native_carry::project_slug;
use std::collections::BTreeMap;

const OLD_LIST: &str =
    "# Memory Index\n\n- [Setup](setup.md) — how lokum is set up\n- [Owner](owner.md) — who decides\n";
const OLD_SETUP: &str = "lokum runs the builds.\n";
const NEW_SETUP: &str = "lokum and hetzner run the builds.\n";
const NEW_LIST: &str = "- [Setup](setup.md) — how the build computers are set up\n- [Deploys](deploys.md) — Fridays only\n";

struct Fixture {
    _scratch: tempfile::TempDir,
    home: PathBuf,
    claude: Vec<PathBuf>,
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn fixture() -> Fixture {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let home = root.join("kuvo");
    write(
        &home.join("bin/bot-words.json"),
        include_str!("../../../../resources/shared/bot-words.json"),
    );
    let _taken = kuvo_store::wakes::from_files::take_in(&home, 0).unwrap();
    let bot = home.join("bots/bot_ada");
    write(&bot.join("bot.json"), r#"{"kuvo":1,"id":"bot_ada","name":"Ada"}"#);
    write(&bot.join("session"), "ses_ada");
    write(&bot.join("MEMORY.md"), "# Ada's memory\n\nThe user wants short reports.\n");
    write(&bot.join("memory/MEMORY.md"), OLD_LIST);
    write(&bot.join("memory/setup.md"), OLD_SETUP);
    write(&bot.join("memory/owner.md"), "The user decides.\n");
    let slug = project_slug(&bot.join("workspace"));
    // Your own Claude Code, and one of its accounts in Kuvo.
    let own = root.join("person/.claude");
    let account = home.join("agents/claude/accounts/a1b2c3d4");
    let saved = own.join("projects").join(&slug).join("memory");
    write(&saved.join("MEMORY.md"), NEW_LIST);
    write(&saved.join("setup.md"), NEW_SETUP);
    write(&saved.join("deploys.md"), "Deploys go out on Fridays.\n");
    write(&saved.join(".DS_Store"), "x");
    write(&root.join("elsewhere/secret.md"), "not the bot's");
    write(&root.join("elsewhere/memory/stolen.md"), "not the bot's either");
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("elsewhere/secret.md"), saved.join("linked.md")).unwrap();
    let other = account.join("projects").join(&slug).join("memory");
    write(&other.join("MEMORY.md"), "- [Deploys](deploys.md) — Fridays only\n- [Lokum](lokum.md) — its address\n");
    write(&other.join("deploys.md"), "Deploys go out on Fridays.\n");
    write(&other.join("lokum.md"), "lokum is 10.0.0.2.\n");
    // A third, whose folder for the bot is a link: not followed.
    let linked = root.join("person/linked-claude");
    fs::create_dir_all(linked.join("projects")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("elsewhere"), linked.join("projects").join(&slug)).unwrap();
    Fixture {
        _scratch: scratch,
        home,
        claude: vec![own, account, linked],
    }
}

/// Every file under `folder` (links as where they point), by its path inside it.
fn tree(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![folder.to_owned()];
    while let Some(at) = stack.pop() {
        for entry in fs::read_dir(&at).into_iter().flatten().flatten() {
            let path = entry.path();
            let meta = path.symlink_metadata().unwrap();
            let name = path.strip_prefix(folder).unwrap().display().to_string();
            if meta.file_type().is_symlink() {
                files.insert(name, fs::read_link(&path).unwrap().display().to_string().into_bytes());
            } else if meta.is_dir() {
                stack.push(path);
            } else {
                files.insert(name, fs::read(&path).unwrap());
            }
        }
    }
    files
}

fn claude_trees(fixture: &Fixture) -> Vec<BTreeMap<String, Vec<u8>>> {
    fixture.claude.iter().map(|folder| tree(folder)).collect()
}

fn bring(fixture: &Fixture) -> io::Result<bool> {
    bring_over(&fixture.home, "bot_ada", &fixture.claude, When::Start, &mut || Ok(()))
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

#[cfg(unix)]
#[test]
fn a_linked_home_finds_the_bots_saved_memories_but_a_linked_workspace_cannot_import_anothers() {
    let mut linked = fixture();
    let alias = linked.home.with_file_name("link");
    fs::create_dir(linked.home.join("bots/bot_ada/workspace")).unwrap();
    std::os::unix::fs::symlink(&linked.home, &alias).unwrap();
    linked.home = alias;
    assert!(bring(&linked).unwrap());
    let bot = linked.home.join("bots/bot_ada");
    assert!(bot.join("memory/deploys.md").is_file());
    // A prior completed migration cannot be replayed. In particular, a
    // memory removed since then must stay removed when the bot moves.
    write(&bot.join(BROUGHT), "2\n");
    fs::remove_file(bot.join("memory/deploys.md")).unwrap();
    assert!(!bring_over(&linked.home, "bot_ada", &linked.claude, When::Leaving, &mut || Ok(())).unwrap());
    assert!(!bot.join("memory/deploys.md").exists());

    let mut other = fixture();
    let bot = other.home.join("bots/bot_ada");
    let outside = other.home.join("someone-else");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, bot.join("workspace")).unwrap();
    let project = other.claude[0].join("projects").join(project_slug(&outside));
    write(&project.join("memory/private.md"), "not Ada's");
    let linked_store = other.home.join("linked-store");
    fs::create_dir(&linked_store).unwrap();
    std::os::unix::fs::symlink(&outside, linked_store.join("projects")).unwrap();
    let misplaced = outside.join(project_slug(&bot.join("workspace")));
    write(&misplaced.join("memory/foreign.md"), "also not Ada's");
    other.claude.push(linked_store);
    assert!(bring(&other).unwrap());
    assert!(!bot.join("memory/private.md").exists());
    assert!(!bot.join("memory/foreign.md").exists());
}

#[test]
fn what_claude_code_saved_is_brought_into_the_bots_memory_once_keeping_both_of_one_name() {
    let fixture = fixture();
    let claude_before = claude_trees(&fixture);
    assert!(bring(&fixture).unwrap());
    let bot = fixture.home.join("bots/bot_ada");
    let memory = bot.join("memory");
    let beside = format!("setup-{}.md", &hex::encode(Sha256::digest(NEW_SETUP.as_bytes()))[..8]);
    // Both of one name kept; the rest once; nothing through a link, nothing hidden.
    assert_eq!(text(&memory.join("setup.md")), OLD_SETUP);
    assert_eq!(text(&memory.join(&beside)), NEW_SETUP);
    assert_eq!(text(&memory.join("deploys.md")), "Deploys go out on Fridays.\n");
    assert_eq!(text(&memory.join("lokum.md")), "lokum is 10.0.0.2.\n");
    assert_eq!(text(&memory.join("owner.md")), "The user decides.\n");
    assert_eq!(text(&memory.join("claude-code-earlier.md")), OLD_LIST, "kept word for word");
    let names: Vec<String> = tree(&memory).into_keys().collect();
    let mut expected = ["claude-code-earlier.md", "claude-code.md", "deploys.md", "lokum.md", "owner.md", "setup.md", beside.as_str()];
    expected.sort_unstable();
    assert_eq!(names, expected);
    // Its lists, one, each line once, pointing at the file it means.
    assert_eq!(
        text(&memory.join(LIST)),
        format!(
            "# What Claude Code saved, brought over\n\nWhat Claude Code saved for this bot before Kuvo kept one memory for every agent. Each line names a file in this folder.\n\n\
             - [Setup](setup.md) — how lokum is set up\n\
             - [Owner](owner.md) — who decides\n\
             - [Its earlier list, as it was](claude-code-earlier.md)\n\
             - [Deploys](deploys.md) — Fridays only\n\
             - [Lokum](lokum.md) — its address\n\
             - [Setup]({beside}) — how the build computers are set up\n"
        )
    );
    assert_eq!(
        text(&bot.join("MEMORY.md")),
        "# Ada's memory\n\nThe user wants short reports.\n\n- [What Claude Code saved before](memory/claude-code.md): its memories, brought over into memory/.\n"
    );
    assert!(bot.join(SORT).is_file());
    assert!(bot.join(BROUGHT).is_file());
    // Claude Code's folders are as they were.
    assert_eq!(claude_trees(&fixture), claude_before);
    // A second time changes nothing.
    let after = tree(&fixture.home);
    assert!(!bring(&fixture).unwrap());
    assert_eq!(tree(&fixture.home), after);
}

#[test]
fn a_power_cut_at_any_step_loses_and_doubles_nothing() {
    let whole = fixture();
    let mut steps = 0;
    bring_over(&whole.home, "bot_ada", &whole.claude, When::Start, &mut || {
        steps += 1;
        Ok(())
    })
    .unwrap();
    let expected = tree(&whole.home.join("bots"));
    assert!(steps >= 8, "{steps}");
    for cut in 0..steps {
        let fixture = fixture();
        let claude_before = claude_trees(&fixture);
        let mut taken = 0;
        let stopped = bring_over(&fixture.home, "bot_ada", &fixture.claude, When::Start, &mut || {
            if taken == cut {
                return Err(io::Error::other("power cut"));
            }
            taken += 1;
            Ok(())
        });
        assert!(stopped.is_err(), "step {cut}");
        bring(&fixture).unwrap();
        assert_eq!(tree(&fixture.home.join("bots")), expected, "cut before step {cut}");
        assert!(!bring(&fixture).unwrap());
        assert_eq!(tree(&fixture.home.join("bots")), expected, "again after a cut before step {cut}");
        assert_eq!(claude_trees(&fixture), claude_before);
    }
}

#[test]
fn a_bot_with_nothing_saved_by_claude_code_is_left_as_it_is() {
    let fixture = fixture();
    let bot = fixture.home.join("bots/bot_ada");
    fs::remove_file(bot.join("memory/MEMORY.md")).unwrap();
    let empty: Vec<PathBuf> = Vec::new();
    let memory_before = text(&bot.join("MEMORY.md"));
    assert!(!bring_over(&fixture.home, "bot_ada", &empty, When::Start, &mut || Ok(())).unwrap());
    assert_eq!(text(&bot.join("MEMORY.md")), memory_before);
    assert!(!bot.join(SORT).exists());
    assert!(!bot.join("memory").join(LIST).exists());
    assert!(bot.join(BROUGHT).is_file());
}

#[test]
fn memory_is_cut_at_a_lines_end() {
    let line = "x".repeat(99) + "\n";
    let text = line.repeat(200);
    let (kept, cut_short) = cut(&text);
    assert!(cut_short);
    assert_eq!(kept.len(), LIMIT / 100 * 100);
    assert!(kept.ends_with('\n'));
    assert_eq!(cut("short\n"), ("short\n", false));
}

#[test]
fn a_memory_that_cant_be_read_stops_it_for_that_bot_and_changes_nothing() {
    let fixture = fixture();
    let bot = fixture.home.join("bots/bot_ada");
    // Not text: never taken as empty.
    let unreadable: &[u8] = &[0xff, 0xfe, b'm', b'e', b'm'];
    fs::write(bot.join("MEMORY.md"), unreadable).unwrap();
    assert!(bring(&fixture).is_err());
    assert_eq!(fs::read(bot.join("MEMORY.md")).unwrap(), unreadable);
    assert_eq!(text(&bot.join("memory/MEMORY.md")), OLD_LIST, "its old list stays");
    assert!(!bot.join(BROUGHT).exists());
    assert!(!bot.join(SORT).exists());
    // An old list that isn't text is left where it is, too.
    fs::write(bot.join("MEMORY.md"), "# Ada's memory\n").unwrap();
    fs::write(bot.join("memory/MEMORY.md"), unreadable).unwrap();
    assert!(bring(&fixture).is_err());
    assert_eq!(fs::read(bot.join("memory/MEMORY.md")).unwrap(), unreadable);
}

#[test]
fn what_claude_code_saved_after_the_first_pass_is_brought_as_the_bots_first_turn_starts() {
    let fixture = fixture();
    let bot = fixture.home.join("bots/bot_ada");
    bring(&fixture).unwrap();
    // The bot was asked; its first turn took the ask.
    fs::remove_file(bot.join(SORT)).unwrap();
    // A Claude Code taken up from before the update, its own memory still on, saved one more.
    let slug = project_slug(&bot.join("workspace"));
    let saved = fixture.claude[0].join("projects").join(&slug).join("memory");
    write(&saved.join("late.md"), "Saved while the update ran.\n");
    let again = |fixture: &Fixture| bring_over(&fixture.home, "bot_ada", &fixture.claude, When::Turn, &mut || Ok(()));
    assert!(again(&fixture).unwrap());
    assert_eq!(text(&bot.join("memory/late.md")), "Saved while the update ran.\n");
    assert!(text(&bot.join("memory").join(LIST)).ends_with("- [late.md](late.md)\n"));
    assert!(bot.join(SORT).is_file(), "asked about what's new");
    assert_eq!(text(&bot.join(BROUGHT)), "2\n");
    // Once only.
    let after = tree(&fixture.home.join("bots"));
    assert!(!again(&fixture).unwrap());
    assert_eq!(tree(&fixture.home.join("bots")), after);
}

#[test]
fn a_second_pass_with_nothing_new_doesnt_ask_again_and_a_new_bot_is_left_alone() {
    let fixture = fixture();
    let bot = fixture.home.join("bots/bot_ada");
    bring(&fixture).unwrap();
    fs::remove_file(bot.join(SORT)).unwrap();
    let before = tree(&fixture.home.join("bots"));
    bring_over(&fixture.home, "bot_ada", &fixture.claude, When::Turn, &mut || Ok(())).unwrap();
    let mut expected = before.clone();
    expected.insert("bot_ada/memory-brought".into(), b"2\n".to_vec());
    assert_eq!(tree(&fixture.home.join("bots")), expected);
    // A bot made since is marked as brought over: its own memory/ isn't Claude Code's.
    let fresh = self::fixture();
    let made = fresh.home.join("bots/bot_ada");
    write(&made.join(BROUGHT), "2\n");
    let before = tree(&fresh.home.join("bots"));
    assert!(!bring(&fresh).unwrap());
    assert!(!bring_over(&fresh.home, "bot_ada", &fresh.claude, When::Turn, &mut || Ok(())).unwrap());
    assert_eq!(tree(&fresh.home.join("bots")), before);
}

fn hold(fixture: &Fixture, hold: Option<&str>) {
    use kuvo_store::wakes::{Database, Place};
    let place = Place { id: "bot_ada".into(), hold: hold.map(Into::into), ..Place::default() };
    Database::of(&fixture.home).write(|tables| tables.put_place(&place)).unwrap();
}

#[test]
fn a_bot_that_was_moving_as_the_box_started_is_brought_over_as_its_next_turn_starts() {
    let fixture = fixture();
    let bot = fixture.home.join("bots/bot_ada");
    let claude_before = claude_trees(&fixture);
    hold(&fixture, Some("moving:mov_ada"));
    let before = tree(&fixture.home.join("bots"));
    assert!(!bring(&fixture).unwrap());
    assert_eq!(tree(&fixture.home.join("bots")), before, "a move's to change while it holds it");
    // It stayed here: the move let go of it, and its next turn starts.
    hold(&fixture, None);
    let turn = || bring_over(&fixture.home, "bot_ada", &fixture.claude, When::Turn, &mut || Ok(()));
    assert!(turn().unwrap());
    assert_eq!(text(&bot.join("memory/lokum.md")), "lokum is 10.0.0.2.\n");
    assert_eq!(text(&bot.join("memory/setup.md")), OLD_SETUP);
    assert!(text(&bot.join("MEMORY.md")).starts_with("# Ada's memory\n\nThe user wants short reports.\n"));
    assert!(bot.join(SORT).is_file(), "asked to sort them");
    assert_eq!(text(&bot.join(BROUGHT)), "2\n");
    assert_eq!(claude_trees(&fixture), claude_before);
    let after = tree(&fixture.home.join("bots"));
    assert!(!turn().unwrap());
    assert_eq!(tree(&fixture.home.join("bots")), after, "once");
}

#[test]
fn a_leaving_bot_takes_its_old_computers_memories_and_gets_the_new_ones_there() {
    let old = fixture();
    let bot = old.home.join("bots/bot_ada");
    // Another bot of this computer's, with memories of its own in the same Claude Code.
    let bea = old.home.join("bots/bot_bea");
    write(&bea.join("bot.json"), r#"{"kuvo":1,"id":"bot_bea","name":"Bea"}"#);
    let theirs = old.claude[0].join("projects").join(project_slug(&bea.join("workspace")));
    write(&theirs.join("memory/private.md"), "Bea's alone.\n");
    let claude_before = claude_trees(&old);
    // The move holds it as it's packed, brought over before as the box started or not.
    hold(&old, Some("moving:mov_ada"));
    let leave = || bring_over(&old.home, "bot_ada", &old.claude, When::Leaving, &mut || Ok(()));
    assert!(leave().unwrap());
    assert_eq!(text(&bot.join("memory/deploys.md")), "Deploys go out on Fridays.\n");
    assert!(!bot.join("memory/private.md").exists());
    // Packed again after a late save: that goes too, and nothing twice.
    let saved = old.claude[1].join("projects").join(project_slug(&bot.join("workspace"))).join("memory");
    write(&saved.join("late.md"), "Saved as it left.\n");
    let count = tree(&bot.join("memory")).len();
    assert!(leave().unwrap());
    assert_eq!(tree(&bot.join("memory")).len(), count + 1);
    fs::remove_file(saved.join("late.md")).unwrap();
    assert_eq!(claude_trees(&old), claude_before, "Claude Code's own files stay as they were");

    // On the other computer, where it lived before: what Claude Code saved for it there is brought
    // as its first turn starts, beside what came.
    let new = fixture();
    let there = new.home.join("bots/bot_ada");
    fs::remove_dir_all(&there).unwrap();
    for (name, bytes) in tree(&bot) {
        let file = there.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
    }
    let saved = new.claude[0].join("projects").join(project_slug(&there.join("workspace"))).join("memory");
    write(&saved.join("there.md"), "Known only there.\n");
    assert!(bring_over(&new.home, "bot_ada", &new.claude, When::Turn, &mut || Ok(())).unwrap());
    assert_eq!(text(&there.join("memory/there.md")), "Known only there.\n");
    assert_eq!(text(&there.join("memory/late.md")), "Saved as it left.\n");
    assert_eq!(text(&there.join("MEMORY.md")).matches("memory/claude-code.md").count(), 1);
    assert_eq!(text(&there.join(BROUGHT)), "2\n");
}

#[test]
fn a_move_keeps_an_edit_to_the_old_list_while_copying_memories() {
    let fixture = fixture();
    let bot = fixture.home.join("bots/bot_ada");
    let old = bot.join("memory/MEMORY.md");
    let edit = "- [New decision](owner.md)\n";
    let mut edited = false;
    let result = bring_over(&fixture.home, "bot_ada", &fixture.claude, When::Leaving, &mut || {
        if !edited && bot.join("memory/claude-code-earlier.md").exists() {
            write(&old, edit);
            edited = true;
        }
        Ok(())
    });
    assert!(edited);
    assert_eq!(fs::read_to_string(&old).ok().as_deref(), Some(edit));
    assert!(result.is_err());
    assert!(!bot.join(BROUGHT).exists());
    bring(&fixture).unwrap();
    assert!(text(&bot.join("memory").join(LIST)).contains(edit));
    assert_eq!(text(&bot.join("memory/claude-code-earlier.md")), OLD_LIST);
}

#[test]
fn a_first_turn_keeps_an_edit_made_while_adding_the_memory_link() {
    let fixture = fixture();
    let bot = fixture.home.join("bots/bot_ada");
    let main = bot.join("MEMORY.md");
    let edit = "New instructions.\n";
    let mut edited = false;
    let result = bring_over(&fixture.home, "bot_ada", &fixture.claude, When::Turn, &mut || {
        if !edited && bot.join("memory").join(LIST).exists() {
            write(&main, edit);
            edited = true;
        }
        Ok(())
    });
    assert!(edited);
    assert_eq!(text(&main), edit);
    assert!(result.is_err());
    assert!(!bot.join(BROUGHT).exists());
    bring(&fixture).unwrap();
    assert!(text(&main).starts_with(edit));
    assert_eq!(text(&main).matches("memory/claude-code.md").count(), 1);
}

/// A bot whose memory has grown past its limit.
fn grown() -> (Fixture, PathBuf) {
    let fixture = fixture();
    let bot = fixture.home.join("bots/bot_ada");
    fs::remove_dir_all(bot.join("memory")).unwrap();
    write(&bot.join("memory/deploys.md"), "Deploys go out on Fridays.\n");
    write(&bot.join("MEMORY.md"), &"- a fact kept for next time\n".repeat(400));
    (fixture, bot)
}

/// What the bot is asked at `now` (ms), and the copies there after it.
fn asked(fixture: &Fixture, bot: &Path, now: u64) -> (Option<String>, Vec<String>) {
    let said = tidy::ask(bot, &Words::read(&fixture.home).unwrap(), &mut Map::new(), now);
    let mut copies: Vec<String> = kuvo_store::files::list_of(&bot.join(tidy::COPIES)).into_iter().map(|name| name.into_string().unwrap()).collect();
    copies.sort();
    (said, copies)
}

#[cfg(unix)]
#[test]
fn a_copy_that_leads_back_to_the_memory_itself_is_never_taken_for_one() {
    // The copy's folder is a link to the bot's own, one of its files is, or its files are the same
    // ones by another name: tidying would change them too.
    let links: [(&str, &dyn Fn(&Path, &Path)); 3] = [
        ("its folder", &|bot, copy| std::os::unix::fs::symlink(bot, copy).unwrap()),
        ("a file", &|bot, copy| {
            fs::create_dir_all(copy.join("memory")).unwrap();
            fs::copy(bot.join("memory/deploys.md"), copy.join("memory/deploys.md")).unwrap();
            std::os::unix::fs::symlink(bot.join("MEMORY.md"), copy.join("MEMORY.md")).unwrap();
        }),
        ("the same files", &|bot, copy| {
            fs::create_dir_all(copy.join("memory")).unwrap();
            for file in ["MEMORY.md", "memory/deploys.md"] {
                fs::hard_link(bot.join(file), copy.join(file)).unwrap();
            }
        }),
    ];
    for (what, link) in links {
        let (fixture, bot) = grown();
        let before = text(&bot.join("MEMORY.md"));
        fs::create_dir(bot.join(tidy::COPIES)).unwrap();
        link(&bot, &bot.join(tidy::COPIES).join("5"));
        let (said, _) = asked(&fixture, &bot, 1_000);
        // Tidied where it stands, as an agent's edit in place does.
        fs::write(bot.join("MEMORY.md"), "- one\n").unwrap();
        fs::write(bot.join("memory/deploys.md"), "").unwrap();
        if let Some(said) = said {
            let copy = PathBuf::from(said.split("as it is now, in ").nth(1).unwrap().split(": leave").next().unwrap());
            assert_eq!(text(&copy.join("MEMORY.md")), before, "{what}");
            assert_eq!(text(&copy.join("memory/deploys.md")), "Deploys go out on Fridays.\n", "{what}");
        }
    }
}

#[test]
fn old_copies_go_once_they_hold_too_much_together_and_the_newest_stays() {
    let (fixture, bot) = grown();
    let copies = bot.join(tidy::COPIES);
    for at in 1..=6 {
        let file = copies.join(format!("{at}/MEMORY.md"));
        write(&file, "");
        fs::File::options().write(true).open(&file).unwrap().set_len(15 << 20).unwrap();
    }
    let (said, left) = asked(&fixture, &bot, 7);
    assert!(said.is_some());
    assert_eq!(left, ["3", "4", "5", "6", "7"], "the oldest go, down to 64 MB");
    assert_eq!(tree(&copies.join("7/memory")), tree(&bot.join("memory")));
    assert_eq!(text(&copies.join("7/MEMORY.md")), text(&bot.join("MEMORY.md")));
}

/// The most memory this process has had, in bytes, since the last look.
#[cfg(target_os = "linux")]
fn peak() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("VmHWM")).unwrap();
    let kb: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    fs::write("/proc/self/clear_refs", "5").unwrap();
    kb * 1024
}

#[cfg(target_os = "linux")]
#[test]
fn a_huge_file_in_a_memory_or_in_a_copy_is_never_read_in() {
    for (what, file) in [("Claude Code's list", "memory/claude-code.md"), ("a copy", "memory-copies/5/MEMORY.md")] {
        let (fixture, bot) = grown();
        let words = Words::read(&fixture.home).unwrap();
        write(&bot.join(file), "");
        fs::File::options().write(true).open(bot.join(file)).unwrap().set_len(600 << 20).unwrap();
        peak();
        let before = peak();
        let said = tidy::ask(&bot, &words, &mut Map::new(), 1_000);
        let after = peak();
        assert!(after < before + (200 << 20), "{what}: {} MB", (after - before) >> 20);
        assert_eq!(said.is_some(), what == "a copy", "{what}");
    }
}
