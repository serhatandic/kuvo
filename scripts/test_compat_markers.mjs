// Retain the compatibility documentation checks for the native box, helper and scripts.
// The list also describes released implementations: not every entry has a native code marker.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const repo = fileURLToPath(new URL("../", import.meta.url));
const protocol = fs.readFileSync(path.join(repo, "protocol/PROTOCOL.md"), "utf8");
const section = protocol.split("\n## For released Macs")[1].split("\n## ")[0];
const listed = [...section.matchAll(/<!-- compat: (0\.7|beta\.1|beta\.30|layout\.4) ([a-z0-9-]+) -->/g)].map(match => `${match[1]} ${match[2]}`);
const known = new Set(listed);
// These items already have markers in retained code. Keep the reverse check
// for them too, so removing their final marker fails instead of silently
// turning them into historical-only documentation.
const retained = [
  "0.7 engine-passthrough", "0.7 engine-stop", "0.7 files", "0.7 keeper",
  "0.7 keeper-number", "0.7 kuvo-keys", "0.7 pages-addresses", "0.7 settings",
  "beta.1 deleted-bots", "beta.30 helper-handover",
  // The released TypeScript keeper alone retains beta.30 old-code and rollback-data.
];

const roots = ["box/crates", "box/resources", "mac/helper/Sources", "scripts"];
const keeper = /^box\/resources\/keeper\/[^/.]+$/;
const frozen = file => keeper.test(file) || file === "box/resources/browser/kuvo-browser.js";
const excluded = new Set(["scripts/compat.sh", "scripts/test_compat_markers.mjs", "scripts/test_compat_scan.mjs"]);
function* files(folder) {
  for (const entry of fs.readdirSync(path.join(repo, folder), { withFileTypes: true })) {
    const file = `${folder}/${entry.name}`;
    if (entry.isDirectory() && !["target", "node_modules"].includes(entry.name) && !entry.name.startsWith(".")) yield* files(file);
    else if (entry.isFile() && (/\.(rs|swift|js|mjs|sh|py)$/.test(file) || keeper.test(file)) && !excluded.has(file)) yield file;
  }
}
const markers = [];
for (const root of roots) for (const file of files(root)) {
  const lines = fs.readFileSync(path.join(repo, file), "utf8").split("\n");
  lines.forEach((line, i) => {
    const match = line.match(/COMPAT\(((?:0\.7|beta\.1|beta\.30|layout\.4)(?:\s+[^)]*)?)\)(.*)/);
    if (!match) return;
    let rest = match[2];
    // Native doc comments may span lines.
    if (file.endsWith(".rs")) {
      for (let j = i + 1; j < lines.length; j++) {
        const continuation = lines[j].match(/^\s*\/\/[\/!]?\s+(\S.*)$/);
        if (!continuation || continuation[1].includes("COMPAT(")) break;
        rest += ` ${continuation[1]}`;
      }
    }
    markers.push({ file, where: `${file}:${i + 1}`, tag: match[1], rest });
  });
}
const KEPT = "Goes on the user's word, once no Mac from before 1.0 connects.";
const NEXT = "Goes in #717's next part.";
const GOES = {
  "0.7": [KEPT, NEXT, "Goes 3 months after 0.8.0.", "Goes once a release with one is the newest.", "Goes on the user's word, once no 0.7 Mac is expected to update."],
  "beta.1": [KEPT, "Goes when 0.8.0 ships.", "Goes 3 months after 0.8.0."],
  "beta.30": ["Goes once no box is from before beta.31."],
  "layout.4": ["Goes once supported upgrades and rollbacks no longer use layout 4 setup records."],
};
const kinds = fs.readFileSync(path.join(repo, "protocol/compat-kinds.txt"), "utf8").split("\n").filter(line => line && !line.startsWith("#")).map(line => {
  const [version, item, kind] = line.split(" ");
  return [`${version} ${item}`, kind];
});
const kindByTag = new Map(kinds);

test("released compatibility entries and kinds are unique and known", () => {
  assert.ok(listed.length >= 10);
  assert.equal(known.size, listed.length);
  assert.equal(kindByTag.size, kinds.length);
  assert.deepEqual(kinds.filter(([tag, kind]) => !known.has(tag) || !["stays", "next", "feed"].includes(kind)), []);
});

test("every native compatibility marker names a documented item and its removal condition", () => {
  const marked = new Set(markers.map(m => m.tag));
  assert.deepEqual(retained.filter(tag => !marked.has(tag)), []);
  assert.deepEqual(markers.filter(m => !known.has(m.tag)).map(m => m.where), []);
  assert.deepEqual(markers.filter(m => !/^: \S.* Goes /.test(m.rest) || !GOES[m.tag.split(" ")[0]].some(words => m.rest.trimEnd().endsWith(words))).map(m => m.where), []);
  const ends = { stays: KEPT, next: NEXT, feed: "Goes once a release with one is the newest." };
  assert.deepEqual(markers.filter(m => !frozen(m.file)).filter(m => {
    const end = ends[kindByTag.get(m.tag)];
    const rest = m.rest.trimEnd();
    return end ? !rest.endsWith(end) : rest.endsWith(KEPT) || rest.endsWith(NEXT);
  }).map(m => m.where), []);
});

// The helper and desktop app have their own compatibility cleanup. Every marker
// in the box and its scripts must already carry a review date, however.
test("every box and script compatibility marker has a valid review date", () => {
  const report = execFileSync("sh", [path.join(repo, "scripts/compat.sh")], { encoding: "utf8" });
  const undated = report.split("\n").filter(line => /^UNDATED\s+\S+\s+(box|scripts)\//.test(line));
  assert.deepEqual(undated, []);
});
