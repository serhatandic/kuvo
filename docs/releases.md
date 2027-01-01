# Releases and betas

Only the authorised release owner runs the publishing commands below. For local builds see [Contributing](../CONTRIBUTING.md).

## What's new

`CHANGELOG.md` has one short section for each version. The app's What's New page, the changelog and the release on GitHub all show it, so it's written once. One person writes it before the release, from what `docs/every-change.md` gathered under Unreleased. Then rename Unreleased there to the version, for a full release.

- A line goes in only if someone on the last full release would notice it. Say in one sentence what they can do now. Leave out problems only a beta had.
- Betas use the section of the version they lead to, and it may grow with each.
- With keys, name every system's: `⌘K (Ctrl+K on Windows and Linux)`. The app shows its own.

```markdown
## 0.8.4 - 2027-02-09

A sentence to start with, if it needs one. A release with nothing to tell says only “Nothing you’d notice.”

### Moved

- Usage → Insights
- Saved passwords → Settings › Vault: Bring them over there.

What went, in a few sentences.

### New

- **Files in group chats.** Drop a file into a group chat and every bot in it can read it.

### Also

- Archiving a session no longer scrolls the list.
```

The date is the day it's published. Many lines under Also stand in groups (`#### Bots`). What each part does:

- **Moved** makes it a big release: the page opens by itself, once, at the first start after the update. Use it only when things people know have a new place or are gone.
- **New** shows a small note, once. Five at most.
- **Also** and a start alone show nothing by themselves.

`node scripts/release-notes.mjs check <version>` says what's missing or too long. `release.sh` runs it before it builds and stops there, for betas too. A new place under Moved needs its line in `opens` of `box/crates/kuvo_protocol/src/news.rs`, so its row opens it.

## Ship from the Mini

Set `BETA_VERSION` to the new, unpublished version for a beta. Use the owner's Terminal with the login Keychain unlocked. Finish what's new first. Use a clean checkout of the release commit. The lead needs approval to put its exact tree on public main. Leave the version tag to the publisher.

```sh
scripts/release.sh ship "$BETA_VERSION"
```

For a stable release the command has to say so in words:

```sh
scripts/release.sh ship 0.8.1 --stable
```

There is no confirmation after the plan prints. To inspect a staged release without publishing, use `scripts/release.sh publish "$VERSION" --dry-run` with VERSION set to the staged version. See [what it checks](#what-publishing-checks). Ship checks public main for the same tree, then the local commit ID if main has moved. If public history was rewritten and main has since advanced, append `--target <full-public-commit-SHA>` to the command. The target must have the build's exact tree. The binaries keep the local commit stamp. The script never pushes the checkout.

Leave Terminal open. This can take hours. To resume, run the same command from the same checkout with the same settings. `scripts/release.sh status <version>` shows completed stages. Logs and outputs live under `~/.kuvo-code-build/releases/<version>/`, including `signed/sign-box.log`, `signed/sign-apps.log` and the staged inventory in `release/files.txt`. Preserve this folder, even after an interrupted upload. Never reuse a published version.

### One-time setup

- On an Apple silicon Mac install Xcode, the pinned Rust toolchain, Node with zstd support, Python 3 and GitHub CLI. Use the dedicated Windows build account with its existing MSVC and Ubuntu-kuvo-build WSL setup. Set `KUVO_WIN_HOST=kuvo@your-build-pc` in your shell startup file with `export`. Set `KUVO_WIN_KEY` if the SSH key differs from `~/.ssh/id_ed25519_wintest`. Verify the host key and set up noninteractive SSH once.
- Sign in with `gh auth login --hostname github.com` as the release owner with [release access](https://docs.github.com/en/rest/releases/releases) to serhatandic/kuvo. The account needs write access and the token needs Contents write. Repository rules can still restrict tag creation.
- Make the Marketplace list's key, once ([the command](../account/README.md#marketplace-list)), then pin the public half it prints as `MARKETPLACE_KEY` in `box/crates/kuvo_keeper/src/marketplace_key.rs`. The pin counts only once `node scripts/marketplace-list.mjs check-key` passed through `vault_run`; then [sign the list](../account/README.md#marketplace-list). While the test key is pinned, or the pinned one hasn't signed a list, `ship`, `build`, `sign` and `publish` stop, including rehearsals ([the key](architecture/security.md#the-marketplace-lists-key)).
- Install the Developer ID Application certificate **and private key**. For multiple identities export `SIGN_IDENTITY` as the chosen SHA-1 fingerprint. If restoring a signing machine, restore the original release key (`scripts/set-box-key.sh /path/to/key.pem`, login Keychain service `Kuvo Code box signing key`, account `kuvo-box`) and the original Sparkle key (service `https://sparkle-project.org`, account `ed25519`). Keep existing trust pins. Authorize the signing tools to use those items before leaving the Mac unattended.
- For [notarization](https://developer.apple.com/documentation/notaryapi/submitting-software-for-notarization-over-the-web), open **App Store Connect → Users and Access → Integrations → App Store Connect API**. The Account Holder requests access there if needed. As Account Holder or Admin, open **Team Keys**, click **+** or **Generate API Key**, name it **Kuvo notarization**, assign **Developer**, and generate. Copy the Key ID and Issuer ID. [Apple allows one download](https://developer.apple.com/help/app-store-connect/get-started/app-store-connect-api/). Store the downloaded file outside the checkout. Substitute the real IDs below.

```sh
install -d -m 700 "$HOME/.kuvo-code-build/notary"
mv "$HOME/Downloads/AuthKey_KEYID.p8" "$HOME/.kuvo-code-build/notary/"
chmod 600 "$HOME/.kuvo-code-build/notary/AuthKey_KEYID.p8"
```

Put these three exports in the owner's shell startup file. Open a new Terminal after setup.

```sh
export KUVO_NOTARY_KEY="$HOME/.kuvo-code-build/notary/AuthKey_KEYID.p8"
export KUVO_NOTARY_KEY_ID="KEYID"
export KUVO_NOTARY_ISSUER="issuer-uuid"
```

Preflight runs `xcrun notarytool history` with the same `--key`, `--key-id` and `--issuer` used for every submission. With all three unset it uses the existing `kuvo-notary` Keychain profile. Partial or rejected credentials stop the release. For a rejection use `xcrun notarytool log <submission-id> --key "$KUVO_NOTARY_KEY" --key-id "$KUVO_NOTARY_KEY_ID" --issuer "$KUVO_NOTARY_ISSUER"` or substitute `--keychain-profile kuvo-notary`.

**Optional Windows signing.** Install Windows SDK SignTool and a trusted code signing certificate with noninteractive private-key access in the PC build account's Current User → Personal store. Keep credentials on the PC. Export `KUVO_WIN_CERT_SHA1` on the Mini as the certificate's 40 hex digits without spaces. With no setting the release reports unsigned Windows downloads. With it, any signing, timestamp or verification failure stops the build. Keep the setting unchanged when resuming. A new publisher can still see SmartScreen warnings.

### What ship does

1. Checks Developer ID access, Apple credentials, both update keys against the pinned public keys, GitHub permissions and the PC including WSL. It checks that a Kuvo Helper signed with that identity could read the Keychain items of the Macs that already run Kuvo (`scripts/helper-requirement.sh`). It tests Sparkle using the actual `sign_update` on a small probe. The preflight makes no test upload. Fine-grained token write access can only be confirmed when uploading.
2. Builds and checks six native programs and the Mac app. Signs Windows program copies on the PC when configured, before packing. Signs and notarizes the Mac programs and Helper, then signs the six target packs in one manifest. It copies the signed bridge record from 0.8.0 verbatim.
3. Builds Windows x64 and ARM64 installers and Linux x64 and ARM64 archives on the PC and Mini. Signs Windows apps and launchers before packing and each setup afterwards when configured. Creates `install.sh` and `install.ps1`, exercises the x64 Linux archive and self-tests in an isolated WSL home, and tests `install.ps1` in Windows PowerShell 5.1 with a stand-in server and setup.
4. Signs, notarizes and staples the Mac app and disk image. Signs the Sparkle feed and a final list naming the five app archives. The installers embed the first list and the app archives depend on those bytes. A single list containing their own hashes would be circular. Both signing stages run automatically. `sign-desktop-app.sh` also signs the small copy of Kuvo Helper in `Kuvo.app/Contents/Library`, and `check-desktop-app.sh` fails the release unless that copy is build 1000, for Apple silicon, and has the packed Helper's bundle ID, designated requirement and entitlements ([Mac permissions](architecture/mac-permissions.md)). It's notarized and stapled as part of the app, with no step of its own.
5. Writes the published `install.sh` (which also names the signed Mac app) and `install.ps1`, assembles and verifies each file, opens the disk image, checks the setup payloads, verifies the public commit and existing tag, then prints the same plan as a publish dry run and goes on. The publisher signs the release time once, checks each upload by GitHub's own record of it, publishes the complete draft as a prerelease or stable Latest, refreshes the beta channel with `install.ps1` and `install.sh` last, and only then looks whether people get it all. A retry rechecks the plan and reuses what's in place. A channel file may be unavailable briefly if interrupted during replacement. A release staged before `install.ps1` existed is finished from the checkout that built it: this one stops with “No install.ps1” before it changes anything.
6. Once the release is checked and said to be published, makes the image rented computers start from (`scripts/release-image.sh`, [the template](../account/README.md#the-template)), for up to 45 minutes, clearing up included. It never changes how the release ended: its last line says whether there's a new image or the last good one stays, and `scripts/release.sh image <version>` makes it again. If anything is left at Boat, that line gives the command that clears it (the same with `--clear`). Until 0.8.0 every beta gets one, then only full releases. It needs the login Keychain's `Kuvo rental image key`.
7. Check that online computers confirm the update. Keep a disposable Windows machine for full install, launch, repair, update and uninstall tests. Website changes require separate approval.

### What publishing checks

Before anything is public it stops, with the reason, unless all of this holds:

- The files, the checkout and the tag are one commit. The tag may be on another public commit only if its source is exactly the same (`--target`, or public main). A checkout that changed only the release scripts since may go on.
- A beta goes out as a pre-release on the beta channel, and GitHub's Latest can be read and isn't that beta.
- A stable release has `--stable` in its command, and a beta doesn't.
- The beta channel has nothing newer.

Once the version's own tag is public, GitHub has to say the same: published, a pre-release or not, at that commit, with Latest where the plan has it. Otherwise it stops there and the beta channel stays as it was.

Two questions are kept apart:

1. **Is the right file in place?** GitHub's own record answers at once, with the file's name, id and SHA-256. That decides whether the next step is taken. Another file there stops it.
2. **Do people get it yet?** GitHub's cache can give an older file at a public address for a while. So this is asked once, at the very end, for every file on the version's tag, on the beta tag and at `latest/download/` together, when nothing is left to change. The command names each address that's behind and why, and looks again every minute until all are through. Then `check` reads the release as a computer does. For a stable release, both steps check the contents served through Latest for both Mac download names, both Windows installers, both Linux archives and both install scripts as well as the feeds.

You can close Terminal while it looks: everything is published by then, and the same command only looks again. It also stops looking when a later release has taken the place of this one, and it doesn't keep that one from being published.

A run cut off at any point, also between two changes on GitHub, goes on with the same command. It takes what GitHub has as it is and does nothing twice.

**Recovery and rehearsal.** The individual `build`, `sign`, `publish` (including `--dry-run` and `--target`), `status` and `check` commands remain available. Standalone build still waits for the owner's signatures. `scripts/release.sh check <version>` repeats public verification. For isolated testing on the Mini run `scripts/heavy.sh mac-build python3 -m unittest discover -s scripts -p test_release_ship.py`. It cuts a publication off after each change, keeps every public address behind, and has each check fail once. It uses tiny compiler fixtures, a local PC substitute, ad hoc Mac signatures, test keys and a loopback GitHub stand-in. For a full compiler rehearsal use `scripts/release.sh test-keys <folder> http://127.0.0.1:<port>`, then `scripts/release.sh ship <version> --test <folder> --trial <directory-with-stand-in-gh>` (`--stable` too for a stable version) with the local server running. Test releases stay in `~/.kuvo-code-build/test-releases/`. Test keys cannot publish to GitHub.

## Two feeds

Every computer below 0.8.0 updates to 0.8.0 first, then onward: 0.8.0 is the first stop. A later release can be one too ([a later stop](#a-later-stop)).

- **The frozen feeds** `appcast.xml` and `boxes.json` take earlier versions to 0.8.0. Leave their bytes on `beta` alone. Every stable release copies them onto its own tag from `v0.8.0` before becoming Latest. The pins in `scripts/release-gateway.json` are permanent. The publisher refuses to rebuild or publish 0.8.0. The standalone `release-check.mjs gateway` and the full check verify both feeds on `v0.8.0`, `beta` and Latest, plus the old Mac address. They check both signatures, the disk image and every archive the feeds name. The pinned digest of 0.8.0’s `files.txt` also protects the repair record, the Windows installers, both install scripts and the Linux archives.
- **The live feeds** `appcast-current.xml` and `boxes-current.json` serve computers past 0.8.0. A Mac on 0.8.0 can still depend on the signed live appcast when the keeper cannot replace its app, including on another volume or after a shared installation fails. Keep publishing and checking it. It can freeze at the first release whose own updater can safely replace and roll back the app in every such location, once that release is available to both channels.
- **A release's own record**, `boxes-release.json` on its own tag `v<version>`, from 0.8.0 on: the manifest as it was built, for repair. It is listed in `files.txt` and never changes. (Releases before 0.8.0 repair from `boxes.json` there.)
- **The format**: a release after 0.8.0 is signed `box/2`, which every reader before 0.8.0 refuses and which says the version it `requires`, 0.8.0 or a later stop ([stored formats](architecture/stored-formats.md)). The keeper takes a box/2 release only once that version or a later one runs here as a Rust release, confirmed, with its folders moved; on every path that prepares or switches one (its feed, an app's media, a manual update, an installer over kept data).
- **Who reads which**: a box reads `boxes-current.json` only once it runs 0.8.0 or later as a Rust release, confirmed and moved; otherwise `boxes.json` (so the compatibility step, also numbered 0.8.0, still finds 0.8.0's Rust release). The Mac app built as 0.8.0 or later still names `appcast.xml` as Sparkle's feed and carries the live one as `KuvoCurrentFeedURL`; Sparkle reads the live one only once this Mac's updater says it's past 0.8.0 (`updater.json`, `past`), so an app never takes a release whose box would refuse the move still to come. The private feed does the same in its folder, and keeps every build a feed still offers (the frozen `appcast.xml` keeps naming 0.8.0's last beta).
- **The second update**: the moment 0.8.0's trial is confirmed, the keeper reads the live feed (no wait for its next regular check) and takes what's newer there, as it would any release. A Mac's app follows its box: once the box runs a newer version than the app, the app's Sparkle looks again, now on the live feed.
- **Machines brought up to date over SSH** (a released 0.7.2 or beta.1 Linux machine, by its main): a main past 0.8.0 never sends its own box/2 release, which they'd refuse. It sends 0.8.0's, read from `v0.8.0/boxes-release.json` and checked (signed with Kuvo's key, 0.8.0 exactly, box/1); the machine goes on from 0.8.0 by itself (`kuvo_keeper::stone::for_older`). A private main first checks its own frozen `boxes.json` for that signed Rust release. If the feed still holds a beta it tries the public tag. A failed check records the address of the required download.
- **Reinstalling** follows the same rule. Keep Data normally leaves the installed programs to start again and update themselves. Without them, a moved folder, a removal record or a saved link still means an earlier install. If its confirmed release cannot be established, the installer names the 0.8.0 download on its own tag before replacing anything in the data folder.

The Mac disk image is built, signed and stapled once as `Kuvo.dmg`. macOS's disk image tool has no time limit of its own, so making the image has 5 minutes and opening it 3 (`scripts/disk-image-in-time.py`; it takes seconds). Past that the hung tool is ended and tried once more. If it hangs again, the release stops and says so, and the same command resumes. Sparkle follows its versioned URL in the appcast, including on 0.7.2. Keep the original 0.7.2 enclosure intact when merging a beta. The private feed still uses `Kuvo-<version>.dmg`. For existing Latest links and betas that construct the download URL themselves, the release also publishes the identical image as `KuvoCode.dmg` on both tags. Terminal installs use the app ZIP.

### The second address

From 0.8.0 on, a computer that can't reach a release on GitHub, or gets a 404 for it (or a 410 or 451: gone, or taken down for legal reasons), asks `https://updates.kuvo.run/releases` for the same file ([how](architecture/updates-unstoppable.md#one-updater-per-computer)). If the repository moves or goes away, mirror the exact files at their GitHub paths:

- `latest/download/` and `download/beta/`: `boxes.json`, `boxes-current.json`, `appcast.xml` and `appcast-current.xml`.
- `download/v<version>/`: the newest release's files (`files.txt` lists them), and those of 0.8.0 and every later stop, with their `boxes-release.json`.

Leave the addresses in them as they are: they name GitHub, and a computer looks for each file here once it isn't there. From then on every release goes there as well, at the same time as to GitHub: a computer that only reaches this address takes what's there for the newest. Answer 404 for what isn't here, never a page. Versions before 0.8.0 don't know this address.

### A later stop

A release that later ones can't do without (it converts data in a way a later version no longer can) becomes a stop: add its version to `STOPS` in `scripts/release-lanes.mjs` after it's out and before anything after it is built, and every release after it is signed as requiring it. Nothing else changes in how it's published.

- **On a computer** that's past 0.8.0 but behind the stop, the keeper reads the live feed as always, sees that it can't take the newest release yet, and takes the stop from its own record, `v<stop>/boxes-release.json`. Where the stop requires one before it that the computer hasn't run either, that one comes first. Each is prepared, tried and gone back from like any release, and once it's confirmed the keeper looks at the live feed again at once (`kuvo_keeper::stone::next_stop`).
- **Past a stop** is the version it names or any later one, confirmed. A computer without Kuvo starts at the newest.
- **A computer before 0.8.0** reads the frozen feed and takes 0.8.0, whatever a newer release names.
- **A stop that can't be read** (its tag or record is gone, its signature is wrong) is waited for: the computer says so and looks again at its next check. It never takes the newest instead. So a stop's tag and files stay for good.
- **A stop that fails on some computers** isn't tried there again. Before you build the repaired one, name it in `REPAIRS` beside `STOPS` (`"0.9.1": "0.9.0"`): it's then signed as requiring what the first one did, so a computer where that failed can take it. It's newer than every stop there is, and does all that the first one and every stop after that did: a computer can come to it from before them. Once it's out, add it to `STOPS` at the end; the others stay.
- **A stop is a full release.** A computer that gets no betas has to take it too.
- **By hand**, an installer, a disk image or `kuvo-box update` names the version that's next and changes nothing.
- **The Mac app through Sparkle**, where the keeper can't update it, knows no stops: it takes the newest app, and its box still goes by the stops.
- **On a private channel**, which holds only betas, the keeper takes the public stop, and that computer follows the public channel from then on. Installing a newer private build there doesn't bring it back: over a Kuvo that's there, an installer only starts it.
- **Before a release is published**, `release-check.mjs publishable` checks that every stop on the way to it can be had.

Keep every release and its files intact. GitHub's rule "Protect version tags" lets nobody move or delete a `v*` tag, the owner included. Making a new one works as before, and `beta` isn't covered. The rule doesn't cover a release's files.

Macs on 0.7.x and 0.8.0-beta.1 read `https://github.com/serhatandic/kuvo-code/releases/latest/download/appcast.xml` even with betas on. It must serve 0.8.0’s pinned item. Only a local rehearsal still merges old betas into 0.7.2’s feed. Run `scripts/heavy.sh box node --test scripts/test_legacy_appcast.mjs` on a Mac to replay the transition.

### Files from 0.8.1 on

The 21 files in `files.txt` are six `box-<version>-<target>.tar.gz` packs, five app updates (the Apple silicon zip and four Windows and Linux tarballs), `Kuvo.dmg` and `KuvoCode.dmg`, two Windows setups, two Linux archives, `install.sh`, `install.ps1`, `appcast-current.xml` and `boxes-release.json`. The list itself makes 22. A stable tag adds `boxes-current.json` and both frozen feeds for 25 files.

The carried manifest, repair record and live feed all sign `released` without `switchAt`. Publication updates `released` once and retries reuse those signed bytes.

0.8.0 requires `pack` even though it selects from `packs` by target. Use the Apple silicon entry itself. A main computer can still announce the signed `bridge` to older peers. The archive it names stays at `v0.8.0/box-0.8.0-beta.49.tar.gz`.

The staged and public checks unpack the six final signed packs. Each must match its `box.json` file and bundle hashes, carry its target’s programs and name the release in `bin/box-version` as 0.8.0’s keeper requires. To replay the gateway checks offline, point `KUVO_TEST_RELEASE_ARCHIVE` at 0.8.0’s archived `out/own` directory when running `scripts/heavy.sh box node --test scripts/test_release_lanes.mjs`. The test reads those files locally and changes bytes only in memory.

To test the published reader on a Mac, extract `box`, `protocol`, `scripts` and `LICENSE` from `git archive 0324b2b6bb` into a fresh directory under `~/.kuvo-code-build/`. Copy `scripts/release-test/hop.rs` into that copy’s `box/crates/kuvo_keeper/src/` and append `#[cfg(test)] mod hop;` to its `lib.rs`. There run `KUVO_SHARED_CARGO=0 scripts/cargo-box.sh test -p kuvo_keeper --locked --offline --lib --no-run`. From the current checkout, in a disposable home with outside networking blocked, run `KUVO_TEST_RELEASE_READER=<absolute path to the test executable> scripts/heavy.sh box node --test scripts/test_rust_packs.mjs`. This uses fixture keys, six packs with stand-in programs and five app archives. The released keeper verifies the signed release, stages the local pack and exercises both confirmation and rollback.

## What it builds on

- **The box's programs** come from `scripts/rust-release.sh <version>`. It builds all six on the Mac from one clean commit and checks the commit and target of every program. A mismatch stops staging. It never replaces a staged version. Never stage by hand. Run `scripts/rust-release.sh dry-run` to test staging in a temporary folder.
- **Memory:** a final link of `kuvo-box` takes about 10.5 GB (measured for the arm64 Mac and Linux x64), so `scripts/rust-release.sh` runs as many at once as the computer's memory holds, and at least one (`scripts/rustc-in-turn.sh`). All six are one Cargo run, so that one system's crates compile beside another's link: a link that waits goes first, then the crates of the system that's earliest in the list. The run has the box's lane to itself, before builds that wait.
- **The Mac app's program** (`scripts/build-mac-program.sh`) needs none of the six, so the release compiles it beside them, its own largest crate taking turns with theirs. What it says is in `mac-program.log` in the release's folder. If it fails, that's said at once and again when the six are done; they're kept. Its version and commit are written in after it's compiled, as into the six. One without them is refused before it's signed, in the finished bundle and in the disk image.
- **Made once:** the packs for Linux and Windows are made before the Mac app, whose build takes them as they are. The Mac's two are made there and again once their programs are signed. The route data the PC builds need is made for the first of the four and kept in the release's `generated` folder.
- **A failed or stopped build:** the end of the output names the crate and system that failed, with its error. Run the same command again: what was compiled and linked stays, also after a commit that changed none of the files a program is built from. When a link for Arm still took 22 GB, two at once on 16 GB swapped for 35 minutes without finishing.
- **Build ahead:** `scripts/rust-release.sh prebuild` in the release's checkout builds the six as soon as main is settled. Then `git checkout` the release commit there and ship: only what changed since compiles, and nothing when the source is the same, whatever the commit or version. Keep that checkout's `box/target` until the release is staged. The commit and version are written into the finished programs (`scripts/stamp-programs.py`), before anything is signed. A program that has no stamp, two, or another commit's or version's is refused then, and again before signing. `scripts/linked-programs.py` refuses a program Cargo kept that isn't known to be of the source there.
- Keep release compilers, cross-build wrappers, staged releases and developer reference copies in `~/.kuvo-code-build/` (`BUILD_HOME` selects another). Kuvo's running home is not a developer workspace: its launchers clear old temporary files. `scripts/rust-release.sh fetch-tools` installs missing pinned Zig and llvm-mingw after checking their SHA-256; the release build does this automatically.
- Rust release self-tests run `kuvo-box selftest` on each runnable target. Do not download or advance an OpenCode version with a Kuvo release. Keep the historical engine metadata unchanged in the target packs and signed manifest until older Rust readers and the stored bridge pack are retired.
- **Windows:** `scripts/build-desktop-pc.sh` builds `KuvoSetup-x64.exe` and `KuvoSetup-arm64.exe` on the PC from the app and the signed box release it carries ([the app on Windows](architecture/windows-app.md)). `scripts/windows-installer.py` writes their `install.ps1`, with the version and each setup’s SHA-256 in it.
- **Linux:** the same script makes `Kuvo-linux-x86_64.tar.gz` and `Kuvo-linux-aarch64.tar.gz`, and `scripts/linux-installer.py` their `install.sh`, with the version and each file's SHA-256 in it. The same script installs on a Mac: the release writes it again once the Mac app is signed (`--mac`), as that names the app's zip. Release notes use the version tag's GitHub URL. Verify any website route separately ([the app on Linux](architecture/linux-app.md)).
- **The installed apps' updates (Windows, Linux):** each build also leaves `app-<version>-<target>.tar.gz`. `sign-box.mjs --apps` names the four in `boxes.json`; the setups and archives carry the manifest from before, which names no app.
- **The Mac:** its signed app, as `ditto` zips it (`app-<version>-aarch64-apple-darwin.zip`), is named in `boxes.json` like the others, and each Mac's Kuvo updates the app from it. Where the Mac updater is unavailable Sparkle follows the [two feeds](#two-feeds). Stable builds, 0.7.x and beta.1 use Latest. Newer public betas use the fixed `beta` tag. The user tries a Mac update first with `scripts/try-desktop-update.sh` (its usage says how).

## The private feed

**Use Developer ID Application for every private build.** Keychain access depends on
the Helper’s whole designated requirement. Switching identities can leave a Mac unable
to open its link and Vault keys. `scripts/helper-requirement.sh` checks the private build
and its Mac packs, and runs in public preflight and signing too. Never weaken the check
to pass a build. See [update recovery](architecture/updates-unstoppable.md).

`ship` leaves the private server alone. For a computer still following it, first verify the public beta's links and version. The handover replaces only the private feed's `boxes.json` with the verified `out/channel/boxes.json` using an adjacent temporary file and an atomic rename. Preserve the private appcast and all packs until every computer has confirmed. Recover by releasing a newer signed version.
