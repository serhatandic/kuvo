// Public history may differ from the local build's. Only a full commit with the
// same tree can stand in for it. An existing tag takes precedence over --target.
import { execFileSync } from "node:child_process";

const [repo, version, build, requested] = process.argv.slice(2);
function fail(message) {
  console.error(message);
  process.exit(1);
}
const automatic = requested === "--auto";
let target = automatic ? build : requested;
if (![build, target].every(value => /^[0-9a-f]{40}$/.test(value))) fail("Give both commits as 40 hex digits.");
const api = route => JSON.parse(execFileSync(process.env.GH || "gh", ["api", `repos/${repo}/${route}`],
  { encoding: "utf8", maxBuffer: 32 * 1024 * 1024 }));
const tree = execFileSync("git", ["rev-parse", "--verify", `${build}^{tree}`], { encoding: "utf8" }).trim();
// Public main may be a scrubbed copy. Resolve it once, and give the publisher
// only the full SHA that was checked. Never pass a moving branch to gh release.
if (automatic) {
  const head = api("commits/main");
  if (head.commit?.tree?.sha === tree && /^[0-9a-f]{40}$/.test(head.sha)) target = head.sha;
}
const commit = api(`commits/${target}`);
if (commit.sha !== target || commit.commit?.tree?.sha !== tree) fail(`${target} doesn't match the files built from ${build}.`);
const tag = `tags/v${version}`;
const existing = api(`git/matching-refs/${tag}`).find(entry => entry.ref === `refs/${tag}`);
if (existing && existing.object?.sha !== target) fail(`v${version} already exists and doesn't point directly to ${target}.`);
if (automatic) console.log(target);
