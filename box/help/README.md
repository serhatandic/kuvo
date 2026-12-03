# Help shipped with Kuvo

`docs/` contains the user-facing docs from the Kuvo website repository
(`kuvo-web`), at the commit recorded in `docs-revision` (from
`src/content/docs/`, initially 27 November 2026). These are source documents, not a
download from the currently published site. Keep them together and retain their
front matter.

The Rust box embeds these documents when it builds, together with the generated
app map. Each release therefore carries the help available at its own source
revision, including when it cannot reach the internet. The local and CI release
builders supply the release's version as `KUVO_APP_VERSION`; development
builds without this value must not claim to be a release.

When updating these docs from Kuvo's website repository, copy the complete
Markdown set from one chosen commit into `docs/` and update `docs-revision`.
Do that as part of the app change when the website's documentation is
also updated. A release builds from its own copy; it must never fetch the
website's latest help during a build or while answering a question.

Where a document's prose and the generated app map disagree on a label or
location, use the generated map for the actual app version and platform.
