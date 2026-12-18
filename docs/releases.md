# Releases and betas

CLAUDE.md points here. See `CONTRIBUTING.md` for build and changelog instructions. Tags and public publication only on the user's word.

## Changes in the Updates menu

For each release, including betas, pick two changes from the changelog diff since the previous release. Add the full release version and a short title and sentence for each change to `changes` in `box/crates/kuvo_protocol/src/update_menu.rs` before building. The menu omits picks for versions it does not know.

## Making a release, in order

One script, `scripts/release.sh`, from one clean commit. Its folder is `~/.kuvo-code-build/releases/<version>/`.

1. **Build** (a session or the lead, in a checkout of the commit, no keys): `KUVO_WIN_HOST=kuvo@<the PC> scripts/release.sh build 0.8.0-beta.N`. It builds the six box programs and the Mac app here, and KuvoSetup (x64, ARM64) and the Linux apps (x64, ARM64) on the PC, one heavy build at a time; checks each program carries the commit; and stages `release/` with `files.txt` (each file's SHA-256 and size). Hours. Stopped, it's run again and goes on where it was. On any mismatch nothing is staged, and it says which.
2. **Sign** (the user's Terminal, by the lead's helper, twice): the build waits where it needs a signature and writes the command into `~/.kuvo-code-build/releases/sign-request`: `scripts/release.sh sign 0.8.0-beta.N`. The first time: the Mac's box programs and Kuvo Helper (Developer ID, notarized), the release every installer carries, with the stored TypeScript bridge's manifest signed again to name its pack on the release's own tag (the pack goes there too, unchanged). The second: the Mac app and `KuvoCode.dmg` (Developer ID, notarized, stapled), the Mac's feed (`appcast.xml`, the Sparkle key), and `boxes.json` naming the apps of the Mac, Windows and Linux (the release key). It prints what it did, also into `signed/sign-*.log`. Windows stays unsigned for now (`scripts/desktop-pc/sign.ps1` is the one place).
3. **Test** the commit as people get it, from a test release (below): `scripts/desktop-pc/test-install.sh`, `test-server-install.sh`, and, on a PC that can be thrown away, `test-windows-setup.sh`.
4. **Publish** (the user's Terminal, once the commit is pushed): `scripts/release.sh publish 0.8.0-beta.N --dry-run`, then without `--dry-run`, typing the version. It makes `v<version>` as a draft, uploads every file and downloads each again to check it, checks the tag is whole, publishes it (a beta as a prerelease, a stable release as Latest), then puts on the `beta` tag `KuvoCode.dmg`, the two setups, the frozen feeds, the live ones (the box manifest signed as published now: each computer switches when ready; [two feeds](#two-feeds)) and `install.sh`, last, each replaced in one rename (cut short between deleting the old one and the rename, that file is missing until it's run again). Run again after a failure, it goes on. It refuses a version older than the beta channel's, and any file that names an address only some computers reach (a tailnet, a local network).
5. **Check** (anyone): `scripts/release.sh check 0.8.0-beta.N`: the release from its links, as a computer sees it.

`scripts/release.sh status <version>` says where a release stands. Betas go on the `beta` tag; a stable release (0.8.0 and after; none comes before it) goes the same way, and its own tag is marked Latest once every file there is checked. `publish` follows the plan in `scripts/release-lanes.mjs` and calls no tag whole, nor publishes one, short of a file, with a file that isn't the one built, or with a frozen feed that isn't 0.8.0's pinned one.

**A test release** is the same with `--test <folder>` after the version: keys made by `scripts/release.sh test-keys <folder> http://127.0.0.1:<port>`, staged in `~/.kuvo-code-build/test-releases/`, signed ad hoc and with the test keys where the build waits, at that address. `scripts/release.sh site <version> --test <folder> <site>` lays it out as GitHub would serve it; `check <version> --test <folder> --from <address>` checks it there. Nothing publishes it: `publish` takes only Kuvo's own keys at GitHub's addresses. Publishing can be tried with one, against a stand-in for GitHub on this computer: `publish <version> --test <folder> --trial <folder with a stand-in gh>`.

## Two feeds

Every computer below 0.8.0 updates to 0.8.0 first, then onward: 0.8.0 is the one stepping stone.

- **The frozen feeds**, `appcast.xml` and `boxes.json` (on the `beta` tag and on the release marked Latest), are what every version before 0.8.0 reads. From 0.8.0 on they are 0.8.0's for good: 0.8.0 publishes them, `publish` then writes their size and SHA-256 into `release-gateway.json`, and the lead commits it as `scripts/release-gateway.json`. Every release after 0.8.0 downloads them from `v0.8.0`, checks them against those pins, and puts the very same bytes on the `beta` tag and, if it is stable, on its own tag (which becomes Latest). Without the pins nothing after 0.8.0 is published.
- **The live feeds**, `appcast-current.xml` and `boxes-current.json` beside them, are what 0.8.0 and later read. 0.8.0 publishes its own under both names.
- **A release's own record**, `boxes-release.json` on its own tag `v<version>`, from 0.8.0 on: the manifest as it was built, for repair. It is listed in `files.txt` and never changes. (Releases before 0.8.0 repair from `boxes.json` there.)
- **The format**: a release after 0.8.0 is signed `box/2`, which every reader before 0.8.0 refuses and which says it `requires` 0.8.0 ([stored formats](architecture/stored-formats.md)). The keeper takes a box/2 release only once 0.8.0 or later runs here as a Rust release, confirmed, with its folders moved; on every path that prepares or switches one (its feed, an app's media, a manual update, an installer over kept data).
- **Who reads which**: a box reads `boxes-current.json` only once it runs 0.8.0 or later as a Rust release, confirmed and moved; otherwise `boxes.json` (so the compatibility step, also numbered 0.8.0, still finds 0.8.0's Rust release). The Mac app built as 0.8.0 or later reads `appcast-current.xml`. The private feed does the same in its folder.

No release is ever deleted, and no file of a published release changes.

## What it builds on

- **The box's programs** come only from `scripts/rust-release.sh <version> <bridge>`: all six built on the Mac from one clean commit, each checked to carry that commit and be its system's; it stages nothing on a mismatch and never replaces a staged version. Never stage programs by hand: beta.51–53 shipped the same Linux, Intel Mac and Windows programs. `scripts/rust-release.sh dry-run <bridge>` proves it in a temporary folder. The release script calls it with the stored signed TypeScript bridge (`BRIDGE`, by default the newest in `~/.kuvo-code-build/rust-release/*/bridge`).
- Keep release compilers, cross-build wrappers, staged releases and developer reference copies in `~/.kuvo-code-build/` (`BUILD_HOME` selects another). Kuvo's running home is not a developer workspace: its launchers clear old temporary files. `scripts/rust-release.sh fetch-tools` installs missing pinned Zig and llvm-mingw after checking their SHA-256; the release build does this automatically.
- Rust release self-tests run `kuvo-box selftest` on each runnable target. Do not download or advance an OpenCode version with a Kuvo release. Keep the historical engine metadata unchanged in the compatibility pack and signed manifest until older Rust readers and the stored bridge pack are retired.
- **Windows:** `scripts/build-desktop-pc.sh` builds `KuvoSetup-x64.exe` and `KuvoSetup-arm64.exe` on the PC from the app and the signed box release it carries ([the app on Windows](architecture/windows-app.md)).
- **Linux:** the same script makes `Kuvo-linux-x86_64.tar.gz` and `Kuvo-linux-aarch64.tar.gz`, and `scripts/linux-installer.py` their `install.sh`, with the version and each file's SHA-256 in it. https://kuvo.run/install.sh leads to the one on the `beta` tag ([the app on Linux](architecture/linux-app.md)).
- **The installed apps' updates (Windows, Linux):** each build also leaves `app-<version>-<target>.tar.gz`. `sign-box.mjs --apps` names the four in `boxes.json`; the setups and archives carry the manifest from before, which names no app.
- **The Mac:** its signed app, as `ditto` zips it (`app-<version>-aarch64-apple-darwin.zip`), is named in `boxes.json` like the others, and each Mac's Kuvo updates the app from it. Sparkle still reads `appcast.xml` on the `beta` tag (the newest release's for stable), for Macs on 0.7 and the betas before the updater did this, and wherever a Mac's updater doesn't yet. The user tries a Mac update first with `scripts/try-desktop-update.sh` (its usage says how).

## The private feed

The user's own Macs also update from a private feed on this Mac, as their betas are made today: `scripts/rust-release.sh <version> <bridge>`, then `scripts/heavy.sh mac-build scripts/private-feed.sh build <version>`, which signs the app with the local Apple Development identity and the box manifest with the box release key in the login Keychain. `scripts/set-box-key.sh [key.pem]` provisions that key. Sparkle's build version is `X.Y.ZbN` for betas; keep the changelog's Unreleased heading until a public release is prepared.
