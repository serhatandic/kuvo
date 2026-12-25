// What's new in a release: its section of CHANGELOG.md, the one text the app's What's New page, the
// changelog and the release on GitHub show. A beta has the section of the version it leads to.
//
//   node scripts/release-notes.mjs check <version>    the section is there and short, or it says what isn't and ends with 1
//   node scripts/release-notes.mjs show <version>     the section's words
//
// docs/releases.md, "What's new", says how a section is written. The page reads the same parts in
// box/crates/kuvo_protocol/src/news.rs.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const changelog = fileURLToPath(new URL("../CHANGELOG.md", import.meta.url));
/** The most of each part, so the page stays something people read. */
export const MOST = { intro: 200, moved: 6, gone: 450, new: 5, title: 40, body: 160, also: 20, line: 110 };
const HEADINGS = ["### Moved", "### New", "### Also"];

/** The words under a version's heading, without it; nothing where the changelog has none. */
export function section(version, text = fs.readFileSync(changelog, "utf8")) {
  const base = version.replace(/-beta\..*$/, "");
  const lines = text.split("\n");
  const at = lines.findIndex(line => line === `## ${base}` || line.startsWith(`## ${base} - `));
  if (at < 0) return "";
  const end = lines.findIndex((line, i) => i > at && line.startsWith("## "));
  return lines.slice(at + 1, end < 0 ? undefined : end).join("\n").trim();
}

/** What keeps a section from going out: nothing where it's fine. */
export function faults(version, text) {
  const words = section(version, text);
  const base = version.replace(/-beta\..*$/, "");
  if (!words) return [`CHANGELOG.md doesn't say what's new in ${base}. Write its section, or “Nothing you’d notice.”`];
  const found = [];
  const short = (what, said, most) => { if (said.length > most) found.push(`${what} is ${said.length} characters long, ${most} at most: ${said.slice(0, 60)}…`); };
  const few = (what, count, most) => { if (count > most) found.push(`${what} has ${count} lines, ${most} at most.`); };
  let part = "";
  const count = { "### Moved": 0, "### New": 0, "### Also": 0 };
  for (const line of words.split("\n").filter(Boolean)) {
    if (line.startsWith("### ")) {
      if (!HEADINGS.includes(line)) found.push(`“${line}” isn't a heading What's New knows: ${HEADINGS.join(", ")}.`);
      else if (HEADINGS.indexOf(line) <= HEADINGS.indexOf(part)) found.push(`“${line}” is out of order: ${HEADINGS.join(", ")}.`);
      part = line;
    } else if (line.startsWith("#### ")) {
      if (part !== "### Also") found.push(`“${line}” groups lines only under ### Also.`);
    } else if (line.startsWith("- ")) {
      count[part] = (count[part] ?? 0) + 1;
      const said = line.slice(2);
      if (part === "### Moved") {
        if (!/^.+ → [^:]+(: .+)?$/.test(said)) found.push(`Say where it went (“- Usage → Insights”): ${said}`);
      } else if (part === "### New") {
        const [, title, body] = /^\*\*(.+?)\.?\*\* (.+)$/.exec(said) ?? [];
        if (!title) found.push(`Give it a title (“- **Work Queue.** A list of work.”): ${said}`);
        else { short("A title under New", title, MOST.title); short("A line under New", body, MOST.body); }
      } else if (part === "### Also") short("A line under Also", said, MOST.line);
      else found.push(`Put it under a heading: ${said}`);
    } else if (!part) short("The start", line, MOST.intro);
    else if (part === "### Moved") short("What went", line, MOST.gone);
    else found.push(`Under ${part} each line starts with “- ”: ${line}`);
  }
  few("Moved", count["### Moved"], MOST.moved);
  few("New", count["### New"], MOST.new);
  few("Also", count["### Also"], MOST.also);
  return found;
}

// (Run as a command; imported, it only lends its parts.)
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [what, version, ...rest] = process.argv.slice(2);
  if (!["check", "show"].includes(what) || !version || rest.length) { console.error("Usage: node scripts/release-notes.mjs check|show <version>"); process.exit(2); }
  const found = faults(version);
  for (const fault of found) console.error(`  ✗ ${fault}`);
  if (found.length) process.exit(1);
  if (what === "show") console.log(section(version));
}
