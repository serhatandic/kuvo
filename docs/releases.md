# Releases and betas

CLAUDE.md points here. See `CONTRIBUTING.md` for build and changelog instructions.

- **One release path, made locally (there is no CI):** build the staged Rust programs with `scripts/rust-release.sh`, then package, sign and serve updates with `scripts/heavy.sh mac-build scripts/private-feed.sh build <version>`. This is the local private feed, not a public publication. Tags and public publication require the user's word; there is no automated public release path.
- The private feed signs the app and its helper with the local Apple Development identity, signs the box manifest with the box release key in the login Keychain, and signs the disk image's Sparkle feed item with the private feed's own key. Use `scripts/set-box-key.sh [key.pem]` to provision the existing pinned box key locally if needed. See the private feed script's usage for setup and serving.
- **The private feed's Rust programs** (`scripts/private-feed.sh build`, for local updates) come only from `scripts/rust-release.sh <version> <bridge>`: all six built on the Mac from one clean commit, each checked to carry that commit and be its system's, then staged in `~/.kuvo-code-build/rust-release/<version>/`; it stages nothing on a mismatch and never replaces a staged version. Never stage programs by hand: beta.51–53 shipped the same Linux, Intel Mac and Windows programs. `scripts/rust-release.sh dry-run <bridge>` proves it in a temporary folder.
- Keep release compilers, cross-build wrappers, staged releases and developer reference copies in
  `~/.kuvo-code-build/` (delete this separate developer folder when no longer needed).
  Kuvo's running home is not a developer workspace: its launchers clear old temporary files.
  `scripts/rust-release.sh fetch-tools` installs missing pinned Zig and llvm-mingw in
  `~/.kuvo-code-build/tools/` after checking their SHA-256; the release build does this automatically.
  Keep locally maintained cross-build wrappers in `~/.kuvo-code-build/tools/zig-musl/`; the
  release script keeps its own wrappers in `~/.kuvo-code-build/tools/rust-release-wrappers/`
  so retries reuse cached Linux dependencies. Both release scripts use the absolute
  path `BUILD_HOME` to select another developer folder.
- Rust release self-tests run `kuvo-box selftest` on each runnable target. Do not download or
  advance an OpenCode version with a Kuvo release. Keep the historical engine metadata unchanged
  in the compatibility pack and signed manifest until older Rust readers and the
  stored bridge pack are retired; those versions still need it to update here. Fresh and current
  Rust boxes install OpenCode separately in Accounts. The historical Mac import migrates its
  known database schema without starting OpenCode.
- **Windows:** `scripts/build-desktop-pc.sh` builds `KuvoSetup-x64.exe` and `KuvoSetup-arm64.exe` on the Windows build host from the app and the signed box release it carries. Before a release, `scripts/desktop-pc/test-windows-setup.sh` (given it and a newer setup, which it needs to test updating) installs, updates and uninstalls that very file in a Windows account made for the run ([the app on Windows](architecture/windows-app.md)).
- **Linux:** `scripts/build-desktop-pc.sh` with one `--out` for `linux-x64` and `linux-arm64` makes `Kuvo-linux-x86_64.tar.gz`, `Kuvo-linux-aarch64.tar.gz` and their `install.sh`, with the version and each file's SHA-256 written in it. All three go on the release's own tag; then, last, `install.sh` alone goes on the channel's tag (`beta`), where https://kuvo.run/install.sh leads. Publishing never touches the website. Before a release, `scripts/desktop-pc/test-install.sh` runs the script for real on Linux ([the app on Linux](architecture/linux-app.md)).
- **The installed apps' updates (Windows, Linux):** the same four builds also leave `app-<version>-<target>.tar.gz` and its `.built-from` in `--out`. Upload the packs to the release's own tag. Then sign them into the box's manifest, `sign-box.mjs --apps boxes.json <the tag's download address> <the four packs>`. It refuses packs of another version, processor or commit, or fewer than four. Then `--schedule` signs it as published now, and that `boxes.json` goes on the channel's tag, last. The setups and archives carry the manifest from before, which names no app and needs none. A release without `--apps` updates the computers' Kuvo and leaves their apps as they are.
- Kuvo Code 1.0 is the desktop app in `gpui/`. The planned first public release lets installed 0.7 copies update into it after publication is enabled.
- **The user tries every update first**, the way people will get it, before any release or beta tag: `OLD_APP=<stored-test-app> KEY_DIR=<test-key-folder> NEW_APP=<new-test-app> PROMPT=1 scripts/try-desktop-update.sh` rehearses the Sparkle update with dedicated test bundles and a local feed. To build the new test app instead, give `NEW_RUST_PROGRAMS` (staged native programs) and the corresponding `NEW` version in place of `NEW_APP`.
- Keep the changelog's Unreleased heading until a public release is prepared. Sparkle's build version is `X.Y.ZbN` for betas; the private feed retains its recent builds without a separate beta channel.

Native releases use the six staged Rust programs and the stored signed bridge pack. The primary archive is an exact copy of the Apple silicon target archive; the other targets are named in the signed manifest. The desktop bundle takes `RUST_PROGRAMS` with `TYPESCRIPT_BRIDGE`; the private feed finds both in the staged version directory.
