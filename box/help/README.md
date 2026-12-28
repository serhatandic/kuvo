# Help shipped with Kuvo

[Updating the guide](../../docs/docs-map.md) covers the source, version pin and website checks.
The Markdown in `docs/` and the website revision named in `docs-revision` must match.

The Rust box embeds these documents when it builds, together with the generated
app map. Each release therefore carries the help available at its own source
revision, including when it cannot reach the internet. The release's version is
written into the finished program (`scripts/stamp-programs.py`); development
builds without it must not claim to be a release.

Where a document's prose and the generated app map disagree on a label or
location, use the generated map for the actual app version and platform.
A guide names a place as bold steps joined by `›` (`**Marketplace › Yours**`),
with "pick the computer, then" for a computer's own settings. A unit test in
`kuvo_services` (`browser::help`) fails when a guide page names a place the map
hasn't. Fix both copies together.

## Reading help

The native Kuvo MCP server offers `kuvo_help(question, platform?, version?)`
to agents and bots. Its response contains ranked navigation candidates (with the
kind of control and supported platforms), relevant guide sections, the bundled
release and docs revision, and an allowlisted setup reading. The agent uses these
to answer in words; it cannot open or operate a control with this tool. The
agent's computer and the user's desktop are not assumed to be the same. A
different or unknown desktop version is not an exact match; the tool identifies
the version it actually carries.

Setup readings include computers and their reported versions, and relevant
account and integration states on the agent's computer. No passwords, URLs,
account emails, credentials or raw settings are returned. Account reads use only observed native agent sign-ins and a running OpenCode; they do not
start OpenCode, probe agents, run maintenance, refresh subscriptions or check the separate GitHub for Work Queue sign-in. Unavailable or unrequested state is
unknown, not a sign that nothing is set up. The installed app list is the
locally known setup copy, not a new sign-in check on every computer.

## Checks

From the repository root run both the path tests and the offline MCP scenario.

```sh
scripts/cargo-box.sh test -p kuvo_services --lib --test kuvo_help -- browser::help help_an_agent_asks_offline
```

The build compares `questions.json` with the generated map. The scenario asks through
the authenticated MCP relay. Also compare the answer with the actual menu or settings page.
A parser and a fixture can agree on an outdated path.

## App map

`box/crates/kuvo_services/help_map.rs` is the Cargo build-time generator (in the package that
builds it, so a target folder shared by several checkouts rebuilds it for each). Its output is a JSON artifact with
`schemaVersion`, `version` and `entries`. Each entry has a literal `label`,
a `path` of navigation steps, source file and line, the drawing scope,
control kind, known desktop platforms and searchable keywords. Placeholders
such as `{computer}` and `{app}` mean the row the user picks, not text the app
prints. The generator parses the desktop's Rust syntax and the box's settings,
session actions, account methods and Marketplace label sources. It does not
build or open the desktop, download anything, or commit generated JSON.

The area and settings tables and important parent controls are read from source.
The drawing-module topology in `help_map.rs` describes the remaining contexts
(for example, a file preview is below Files in the side panel). When a new
view is added or moved, keep this table and its question fixtures in step.
Marketplace lists connected apps under Integrations. The map skips the
server, skill and archived session pages in Settings (`ELSEWHERE`). The app
draws those in Marketplace and the sessions list. The generated platform sets describe controls present in
the compiled source, not whether a particular account, computer, permission
or feature makes a control available right now.

Static parsing is not a live UI accessibility tree: runtime labels such as
computer names, model names, box-described values and formatted strings are
not invented. `unresolvedLabelSites` records label expressions the extractor
could not resolve. Where code uses indirect conditions or rendering helpers
that the extractor does not understand, the map may be incomplete. Agents
should use the available setup readings and say when a path cannot be confirmed,
not treat this artifact as a guarantee a button is visible.

`questions.json` gives real how-to questions and independently expected paths,
including exact platform sets. Keep one row per path. Put alternate questions in
`alsoAsk` and give a destination an `id` when a scenario needs to refer to it.
Generation fails if a path or its platform set no longer matches the source.
The Rust MCP scenario also checks that the agent's tool returns the expected
path. Keep expected paths independent of the generated JSON so the fixtures
can catch drift.
