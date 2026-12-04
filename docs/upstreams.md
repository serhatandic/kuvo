# Upstreams

Kuvo Code is built on other projects, and keeps up with them. **The lead (Kuvo Foreman) checks each upstream below every week** and tells the user what it found. Sessions don't check them at their start: they update one only when their task needs it. Either way, this is how to check and update each. (CLAUDE.md points here.)

## Integrations' servers

`box/resources/catalogs/integrations.json` and its Mac counterpart names each integration's server: official URLs, and npm packages pinned to a version (mcp-server-apple-events, @softeria/ms-365-mcp-server, caldav-mcp, @todoist/mcp (formerly @doist/todoist-mcp); and chrome-devtools-mcp in `mcp-catalog.json` beside them). A box's release carries them as its catalogs (`scripts/box-release.sh`). Check the packages on npm (`https://registry.npmjs.org/<package>/latest`) and move the pins, reading their changes for new keys or settings; check that the official URLs still answer, and whether a service now has its maker's own server (move it off the browser or an open-source package when it does).

## Code copied from other projects

- **browser-use**'s page reader, `box/resources/browser/buildDomTree.js` (version in `scripts/third-party-licenses.sh`): the embedded reader from 0.4.2 gives the box browser's tools their numbered interactive elements. Chrome for Testing runs it through CDP. Keep the tool's page-reading contract when porting upstream fixes.
- **Brand marks** in `gpui/assets/marks` come from OpenUsage and models.dev. See
  `gpui/LICENSES-DEPS.md` and `THIRD_PARTY_LICENSES.txt`.

## Packaging and tooling

Also check, and update the same way (build, test, its own commit):

- Sparkle: version and checksum in `scripts/sparkle.sh`. Test updates through the local desktop update rehearsal.
- `dmgbuild` in `scripts/build-dmg.sh`.
- kuvo-web's npm packages (`npm outdated` there), when you work on the site. Pushing kuvo-web deploys kuvo.run, so push only when the user says so.

## Every update

Its own commit, never mixed into the user's task. Build, run the affected tests, run `./scripts/third-party-licenses.sh` and commit `THIRD_PARTY_LICENSES.txt`, update any doc page or README that names the version, and add a `CHANGELOG.md` line when people would notice. If you can't check for updates (no network), say so instead of skipping silently.
