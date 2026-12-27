# Kuvo's GPUI client

Kuvo's current desktop app, for macOS, Linux and Windows. The box owns behavior. GPUI reads its
facts and sends actions through its routes. See [How Kuvo works](../docs/architecture/how-kuvo-works.md).

- `kuvo/` draws the workspace and contains the app’s `shots` binary.
- `kuvo_box/` talks to the box without GPUI.
- `kuvo_ui/` holds the [shared pieces](../docs/ui-pieces.md). Show new ones in `gallery/` first.
- `windows_setup/` builds the [Windows installer](../docs/architecture/windows-app.md).
- `LICENSES-DEPS.md` lists dependencies and licences.

## Setting up

Rust lives in Kuvo's own folders, never in `~/.cargo` or your shell profile:

```sh
export RUSTUP_HOME=$HOME/.kuvo-code/tools/rustup CARGO_HOME=$HOME/.kuvo-code/tools/cargo
export PATH=$CARGO_HOME/bin:$PATH
# Once: curl -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal
```

`rust-toolchain.toml` pins the toolchain (1.98.1, the one GPUI's pinned revision is built with);
rustup fetches it on first use. Xcode is needed. GPUI compiles its Metal shaders when the app
starts (`runtime_shaders`), so the separate Metal toolchain isn't needed.

From `gpui/`, use `../scripts/cargo-locked.sh` for local Cargo builds, tests, checks and shots.
For a long-lived app or gallery window, build first and launch the built executable separately
so the Rust slot frees once the build finishes.

## Windows and Linux builds

Build from a Mac checkout through the PC's dedicated `kuvo` account. On the PC, install the
Visual Studio C++ Build Tools (x64 and ARM64, including its Clang Compiler component) and Windows 11 SDK into the account's
`.kuvo-code/desktop-build/vs`, with Rust's Cargo and rustup homes beside it (`cargo`, `rustup`).
The independent WSL distribution `Ubuntu-kuvo-build` uses Ubuntu 22.04 (glibc 2.35), a user `kuvo`,
and Rust under `~/.kuvo-code/desktop-build`. Linux needs the C/C++ toolchain, pkg-config, fontconfig,
FreeType, X11/XCB, xkbcommon, Wayland, Vulkan, ALSA, D-Bus and the usual development headers.

Supply the corresponding signed release installer media separately (the manifest, target pack,
installer and its runtime files). The build script will not sign anything or read a private key.
For example, from the repository root:

```sh
KUVO_WIN_HOST=kuvo@build-pc KUVO_WIN_KEY=path/to/key \
  scripts/build-desktop-pc.sh --commit HEAD --box-release /path/to/linux-media linux-x64
```

The same script accepts `windows-x64`, `windows-arm64` and `linux-arm64`.
The ARM64 Linux build cross-compiles in the same Ubuntu 22.04 build distro with GCC,
ARM64 multiarch development libraries and the Rust `aarch64-unknown-linux-gnu` target.
On first use it installs missing packages with passwordless sudo in that distro only.
Its carried release must contain the `aarch64-unknown-linux-musl` box pack and, for
Rust releases, the matching executable ARM64 `kuvo-install-bin` bootstrap.
The provisioning script keeps an architecture-filtered APT sources list in
`~/.kuvo-code/desktop-build/arm64-apt.list`; use that list for subsequent APT maintenance
after enabling ARM64 (the ordinary amd64-only mirrors otherwise try to serve ARM64 indices):
```sh
sudo apt-get -o Dir::Etc::sourcelist="$HOME/.kuvo-code/desktop-build/arm64-apt.list" \
  -o Dir::Etc::sourceparts=- update
```
The build checks the ELF header and library resolution under QEMU. Exercise the installer and
its subprocesses on an ARM64 system too. QEMU user mode alone doesn’t cover them.

Where a signed pack is not available yet, `--binary-only --version 0.8.0` returns just the app
program instead of a package (it cannot set up a fresh computer on its own).
The source and generated routes come from the named commit, not the working tree. The PC keeps
Cargo caches per target; `--clean` clears that target's compiled cache, not the toolchain. Logs
and packages include the full commit and target in their names, under `.claude/desktop-builds`
(or select a folder with `--out`). For Linux, the two matching archives must be in the same output folder before the
script writes `install.sh`. See [Linux installation and removal](../docs/architecture/linux-app.md).

## The app

```sh
cd gpui
../scripts/cargo-locked.sh build -p kuvo --features stand-in
./target/debug/kuvo --stand-in   # against a made-up box
```

The `stand-in` feature provides `kuvo::stand_in`, which answers routes in this process and streams
a reply to a send. Without `--stand-in`, an unbundled app attaches to the local box.
For isolated setup and installer checks use the [development bundle](../CONTRIBUTING.md#maintainer-development-setup).

- **First run.** `opening.rs` draws Chief’s example while setup runs. The example has its own clock.
  Sign-in, joining and migration reflect the computer’s actual state. The first jobs come from
  `kuvo/first-jobs`. See `kuvo/tests/opening.rs`.
- **Navigation.** `workspace/column.rs` draws one sidebar across computers. The computer list lives
  in Settings. ⌃4 opens this computer’s Overview. `area.rs` defines area shortcuts and
  `settings/layout.rs` maps topics and tabs. Keep the [help map](../box/help/README.md) in step.
- **Side panel.** Each conversation keeps its tabs. Files, changes, terminals and browser
  use that conversation’s computer and worktree. A narrow window overlays the panel.
  Hiding it preserves its width.

For offscreen app shots, from `gpui/` pass the screen names after `--`.

```sh
../scripts/cargo-locked.sh run -p kuvo --features shots --bin shots -- conversation landing asking narrow empty
```

Output goes to `gpui/shots/screens-<screen>-{light,dark}.png` using the stand-in at a fixed time.

## Drawing contracts

- Keep a single selection holder per conversation. Selectable text reports layout and paints
  the selection; ordered message keys, content paths and byte offsets let it survive streaming
  and paging. Copy rebuilds units from conversation data, not the visible rows, so it spans
  offscreen messages without relayout. Chrome and controls are not selectable text.
- Use [theme roles and colours](../docs/ui-pieces.md#theme). GPUI’s font matching needs
  weight 520 to select SF Medium on macOS.
- Virtualized lists preserve scroll by splicing changed rows rather than resetting the list.
  The conversation follows its tail only while the reader is at the bottom. Menus return focus
  only if they still own it, not when their selected action intentionally moved focus.
- Text fields handle graphemes and IME composition, retain one undo history bounded by bytes,
  and turn pasted line breaks into spaces for single-line fields. Markdown links open only
  supported schemes; code highlighting and line wrapping are presentation, not box rules.

## Running the gallery

```sh
cd gpui
../scripts/cargo-locked.sh build -p kuvo_gallery
./target/debug/kuvo_gallery
```

Pick a block in the sidebar. ⌘⇧L switches light and dark (or the sun and moon button); ⌘[ and
⌘] step through the blocks. Everything is live: type in the fields, open the menus, right-click
the sessions, press "Stream a reply into both" on the chat list and scroll one side back.

## Shots

```sh
../scripts/cargo-locked.sh run -p kuvo_gallery --features shots --bin shots            # every block
../scripts/cargo-locked.sh run -p kuvo_gallery --features shots --bin shots -- menus   # just one
```

GPUI renders each page with Metal into a texture that's read back, so no window opens and no
screen-recording permission is needed. Output goes to `gpui/shots/`.

## Tests

From `gpui/`, run focused scenarios through the shared Rust lane:

```sh
../scripts/cargo-locked.sh test -p kuvo --features stand-in --test screens <filter>
../scripts/cargo-locked.sh test -p kuvo_box --test vectors <filter>
```

The app scenarios use test windows and a stand-in box. Use the matching
target for areas, composer, settings, queue, bots or the panel. `kuvo_box`
tests wire vectors, a loopback stand-in and SSH with a test home.
See [the testing guide](../docs/testing.md).

## Talking to a box

`kuvo_box` discovers the local resident through `run/serve.json`. Remote
computers use paired Noise over the relay. The old SSH route is only for
earlier clients and the tests of it. Browser and terminal
sockets use local HTTP or paired relay. See [the protocol](../protocol/PROTOCOL.md) and
[resident launch and rollback](../docs/architecture/one-client-process.md).

The client draws the box's compatibility status from `kuvo/info`. A box
that's behind can still do ordinary work. If a request cannot be supported
or authorized, the box supplies the refusal.

`kuvo_box/src/follow.rs` selects the merged session list and shared event line where the
box advertises them. Keep the fallback for older boxes. The app retains a send’s ID if it
has to offer it again after losing contact. The box owns delivery and retries.
See [message delivery](../docs/architecture/message-delivery.md).

To list sessions against the stand-in:

```sh
../scripts/cargo-locked.sh run -p kuvo_box --example list_sessions -- --stand-in
```
