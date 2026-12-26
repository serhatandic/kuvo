// What a scenario leaves in a Kuvo home has its entry in what Kuvo keeps, and no more bytes than that says.
// (docs/architecture/kept-files.md, written from box/crates/kuvo_store/src/declarations/kept/places.rs)
import fs from "node:fs";
import path from "node:path";

const units = { KB: 1024, MB: 1024 * 1024 };
const page = fs.readFileSync(new URL("../../docs/architecture/kept-files.md", import.meta.url), "utf8");
const kept = [...page.split("## Tables")[0].matchAll(/^\| `([^`]+)` \| [^|]+ \| (?:—|(\d+) (KB|MB)) \|/gm)]
  .map(([, place, most, unit]) => ({ place, exact: place.replaceAll("*", "").length, most: most ? most * units[unit] : Infinity, like: pattern(place) }))
  .sort((a, b) => b.exact - a.exact);

function pattern(place) {
  const names = place.split("/").map(name => name === "**" ? name
    : name.replace(/[.+()[\]\\^$|]/g, "\\$&").replaceAll("*", "[^/]*").replace(/\{([^}]*)\}/g, (_, some) => `(?:${some.replaceAll(",", "|")})`));
  return new RegExp(`^${names.map((name, at) => {
    const last = at === names.length - 1;
    if (name === "**") return last ? ".*" : "(?:[^/]+/)*";
    return last ? name || ".+" : `${name}/`;
  }).join("")}$`);
}

/** The most bytes the entry of `name` says it has; none where it says nothing. */
export const mostOf = name => kept.find(({ like }) => like.test(name))?.most;

const also = [];
/** What a scenario puts in a home itself, for what Kuvo makes of it. */
export function leaves(...places) {
  also.push(...places.map(pattern));
}

/** What's wrong in the homes in `folder`, a line each. */
export function leftWithoutEntry(folder) {
  const wrong = [];
  const look = (at, home, depth) => {
    let entries;
    try {
      entries = fs.readdirSync(at, { withFileTypes: true });
    } catch {
      return;
    }
    if (path.basename(at) === ".kuvo-code" || entries.some(entry => entry.name === "folder-version.json")) home ??= at;
    if (!home && depth > 5) return;
    for (const entry of entries) {
      // (What Kuvo marks in a repository's own folder goes with that.)
      if (entry.name === ".git") continue;
      const file = path.join(at, entry.name);
      const name = home && path.relative(home, file).split(path.sep).join("/");
      if (entry.isDirectory()) {
        const all = name && kept.find(({ like }) => like.test(`${name}/x`));
        if (all?.most !== Infinity) look(file, home, depth + 1);
        continue;
      }
      if (!name || also.some(like => like.test(name))) continue;
      const entryOf = kept.find(({ like }) => like.test(name.replace(/-(wal|shm|journal)$/, "")));
      if (name === "refused-writes.txt") wrong.push(...fs.readFileSync(file, "utf8").trim().split("\n"));
      else if (!entryOf) wrong.push(`${name} has no entry in what Kuvo keeps`);
      else {
        const size = fs.lstatSync(file, { throwIfNoEntry: false })?.size ?? 0;
        if (size > entryOf.most) wrong.push(`${name} has ${size} bytes, more than its entry says`);
      }
    }
  };
  look(folder, null, 0);
  return [...new Set(wrong)];
}
