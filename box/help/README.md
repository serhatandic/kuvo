# Help shipped with Kuvo

`docs/` contains the user-facing docs from the Kuvo website repository
(`kuvo-web`), at the commit recorded in `docs-revision` (from
`src/content/docs/`, initially 27 November 2026). These are source documents, not a
download from the currently published site. Keep them together and retain their
front matter.

The Rust box embeds these documents when it builds, together with the generated
app map. Each release therefore carries the help available at its own source
revision, including when it cannot reach the internet. The local release
builders supply the release's version as `KUVO_APP_VERSION`; development
builds without this value must not claim to be a release.

When updating these docs from Kuvo's website repository, copy the complete
Markdown set from one chosen commit into `docs/` and update `docs-revision`.
Do that as part of the app change when the website's documentation is
also updated. A release builds from its own copy; it must never fetch the
website's latest help during a build or while answering a question.

Where a document's prose and the generated app map disagree on a label or
location, use the generated map for the actual app version and platform.
A guide names a place as bold steps joined by `›` (`**Marketplace › Skills**`),
with "pick the computer, then" for a computer's own settings. A unit test in
`kuvo_services` (`browser::help`) fails when a guide page names a place the map
hasn't, so a page copied from the website is corrected here first when the app
has moved on, and the website's page with it.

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

The build's path regression fixtures are independent of the generator's
labels, so a changed expected UI path fails the build. The stand-in agent in
`box/crates/kuvo_services/tests/kuvo_help.rs` also checks the retrieval through
the authenticated MCP relay. Run it with
`scripts/cargo-box.sh test -p kuvo_services --test kuvo_help`.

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
The current Marketplace name is Integrations; Apps is the legacy name shown
by older computers. What only an older computer shows is left out, as every
computer runs its own current Kuvo: Marketplace's Your Servers and its servers'
page (Add Server), and the box's own Skills and Archived Sessions pages, which
the app draws in Marketplace and the sessions list instead (`ELSEWHERE`). The generated platform sets describe controls present in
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
including exact platform sets. Generation fails if one of these paths or its
platform set no longer matches the source; the Rust MCP scenario also checks
the expected path is retrieved through the agent's tool. Do not derive the
expected paths from the generated JSON: those fixtures are the drift guard.
