# Adding a page to Your settings

Start with ownership. `YOURS` lists pages from several sources. Only preferences local
to this desktop belong in `yours::Store`. For a computer's settings use its
`kuvo/settings/<id>` page. See [automatic archiving](#automatic-session-archiving) for a
setup-wide example. Desktop source paths below are relative to `gpui/kuvo/src`.

1. **The list entry**: `settings/rows.rs`. Add the page's `listed(...)` line to `YOURS` (its id, icon and
   search keywords: add words people would search for).
2. **The store keys**: `yours/mod.rs`. One typed struct per page, `#[serde(default)]`, with its
   defaults. Add it as a field of `Yours`, read it in `Store::read` (`page(&value, "<id>")`) and
   write it in `Store::write` (the `pages` list): one JSON object per page, keyed by its id. Add a
   `Change` variant per setting, its line in `Change::apply` and its field in `Change::fields`: only
   fields someone picked are written, so a default can change later for everyone who never chose. The
   file is `~/.kuvo-code/desktop/settings.json`. A page that can't be read is its defaults; unknown
   keys are kept as they were; a file that can't be read is set aside, never written over.
3. **The rows**: `rows::yours`, a `"<id>" => ...` arm returning `Block`s. Use the row kinds
   (`Control::Switch`, `Menu`, `Buttons`, `Field`…), never hand-drawn elements: Settings draws
   them with `kuvo_ui`'s shared pieces (`ListRow`, `ListHeader`, `Empty`, and the row's `Button`
   at `ButtonSize::Row`). Every group (`Block::Group`) has its heading. A switch:
   `yours_switch(now.x, Change::X)`. A menu: `Act::Yours(Change::…)` per choice. Something only the
   system opens: `Act::Open(url)`. What the page needs beyond your settings (a list read from the
   system) goes in `YoursFacts`, filled by `SettingsView`, with a `set_…` for tests and shots.
   Few words; a description only where the title isn't enough; never "box".
4. **The behaviour**: whatever the setting changes reads `yours::now(cx)` when it acts, and where it
   must react at once, `cx.observe_global::<yours::Store>(…)` (see `notifications.rs`,
   `panel/files.rs`). What only the operating system does goes behind a function in `yours::desk` /
   `yours/mac.rs` (elsewhere a no-op or `None`), through an injectable `Effects` where tests must see
   it without touching the real system.
5. **The tests**: [the desktop tests](../gpui/kuvo/tests/yours.rs). Each test calls `yours::init(Some(<temp folder>), cx)`,
   clicks the row through the window (`row-<x>-switch`, `row-<x>-menu` then `menu-item-<label>`,
   `row-<x>-<button>`), asserts what the app then does, and reads `Store::read(path)` for the next
   run. Store unit tests are in `yours/mod.rs`.
6. **Shots**: a `settings-yours-<id>` screen in `bin/shots.rs`
   (from `gpui/`, `../scripts/cargo-locked.sh run -p kuvo --features shots --bin shots -- settings-yours-<id>`),
   light and dark.
7. **Agents**: a setting an agent may change too gets its row in `yours/agents.rs` (named as on the
   page: a test compares them) and in `ROWS` of `box/crates/kuvo_services/src/settings/app.rs`, which
   decides that it may. One that isn't there stays only the person's.
8. **Every change**: a line under Unreleased in `docs/every-change.md`.


## Automatic session archiving

**Archive sessions nobody used** in Settings › Sessions is one choice made of the two preferences below.
See `kuvo_setup/src/auto_archive.rs` for the accepted values.

The setup-wide preferences use the existing
`GET/PUT kuvo/agents/api/kuvo/usage/settings` contract (independently versioned
units in `data.settings`, with revisions in `data.versions`). Send only the
changed unit. PUT works on every computer: one that isn’t the main one sends the change on to it, and answers
once it has the main computer’s, or refuses with its name.
Missing units mean off, including for older computers.

| Field | Values | Default |
| --- | --- | --- |
| `autoArchiveDays` | `null` (Off), 7, 14, 30, 90 | `null` |
| `autoArchiveMerged` | Boolean | `false` |

Each computer sweeps only its own sessions. Age uses the last activity;
only a merged PR (not a closed PR) qualifies. Pinned, working, waiting for
an answer, and queued conversations are left alone, including conversations
with a running descendant (including another computer’s reported helper work) or an unfinished turn from before a restart. Auto-archive uses the
ordinary archive and restore actions. After restoring, the same activity or
merged PR cannot trigger another archive.
