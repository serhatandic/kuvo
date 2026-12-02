# Releases and betas

CLAUDE.md points here. See `CONTRIBUTING.md` for build and changelog instructions.

- **Releases come only from the pipeline**: `.github/workflows/release.yml`. A manual run on `main` builds and checks the box release and GPUI bundle, signs and notarizes them, then uploads the dry-run artifacts. The manual dry run does not publish or include the DMG in its uploaded artifacts. Tags stop at verification while the first GPUI publication gate is closed. Don't build or publish a release by hand. Tags come only on the user's word.
- A manual run with `rust_packs` also builds the five Rust box target packs and uploads them with their signed manifest and compatibility pack in `KuvoBox-Rust-dry-run`. To rehearse beta.48 catch-up, use a higher `version` and pass the signed bridge `boxes.json` as `typescript_bridge`.
- **The private feed's Rust programs** (`scripts/private-feed.sh build`, before the first release with a feed) come only from `scripts/rust-release.sh <version> <bridge>`: all five built on the Mac from one clean commit, each checked to carry that commit and be its system's, then staged in `~/.kuvo-code-build/rust-release/<version>/`; it stages nothing on a mismatch and never replaces a staged version. Never stage programs by hand: beta.51–53 shipped the same Linux, Intel Mac and Windows programs. `scripts/rust-release.sh dry-run <bridge>` proves it in a temporary folder.
- Keep release compilers, cross-build wrappers, staged releases and developer reference copies in
  `~/.kuvo-code-build/` (delete this separate developer folder when no longer needed).
  Kuvo's running home is not a developer workspace: its launchers clear old temporary files.
  `scripts/rust-release.sh fetch-tools` installs missing pinned Zig and llvm-mingw in
  `~/.kuvo-code-build/tools/` after checking their SHA-256; the release build does this automatically.
  Keep locally maintained cross-build wrappers in `~/.kuvo-code-build/tools/zig-musl/`; the
  release script makes its own wrappers for each build. Both release scripts use the absolute
  path `BUILD_HOME` to select another developer folder.
- Rust release self-tests run `kuvo-box selftest` on each runnable target. Do not download or
  advance an OpenCode version with a Kuvo release. Keep the historical engine metadata unchanged
  in the compatibility pack and signed manifest until both older Rust readers and the
  TypeScript bridge are retired; those versions still need it to update here. Fresh and current
  Rust boxes install OpenCode separately in Accounts. The historical Mac import migrates its
  known database schema without starting OpenCode.
- Kuvo Code 1.0 is the desktop app in `gpui/`. The planned first public release lets installed 0.7 copies update into it after publication is enabled.
- **The user tries every update first**, the way people will get it, before any release or beta tag: `PROMPT=1 scripts/try-desktop-update.sh` rehearses the Sparkle update with dedicated test bundles and a local feed.
- **After publication is enabled**, an annotated `vX.Y.Z-beta.N` tag on `main` will go through the same pipeline as a prerelease, with the changelog's Unreleased notes as they are (don't rename the heading); Sparkle will offer it to clients opted into beta updates. The update feed keeps the newest release and any newer beta (`scripts/merge-appcast.py`). Sparkle ignores anything after a dash, which is why the build version is `X.Y.ZbN`.
