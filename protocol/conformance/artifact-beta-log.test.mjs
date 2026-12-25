// COMPAT(2027-02-28): the list of artifacts as a beta kept it. Goes with `artifacts/beta_log.rs`.
import assert from "node:assert/strict";
import path from "node:path";
import {test} from "node:test";
import {DatabaseSync} from "node:sqlite";
import {seedLongOutputHistory} from "./output-history.mjs";
import {boxBinary, request} from "./adapter.mjs";
import {bench} from "./bench.mjs";

const headers={"x-kuvo-from":"app"};

// Bringing it along must finish before the resident's 120-second trial ends, even if one output
// has thousands of saved versions.
test("a beta's large list of artifacts comes along before the resident trial deadline", { timeout: 100000 }, async t => {
  const { computer } = await bench(t);
  const system = process.platform === "win32" ? path.join(process.env.SystemRoot, "System32") : "/usr/bin:/bin";
  const here = await computer("Long Outputs history", boxBinary(), () => ({
    PATH: system, KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_PRICE_FEEDS: "off",
    KUVO_TEST_RELEASE_FEED: "http://127.0.0.1:9/boxes.json",
  }));
  const { id, updated } = seedLongOutputHistory(here.home);
  const began = performance.now();
  const child = here.start();
  const record = await child.ready();
  const ready = await request(record, "GET", "kuvo/info", undefined, headers, 60000);
  assert.equal(ready.status, 200, ready.text);
  // (The box answers while it's still brought: what needs the history waits for it, whole.)
  const output = await request(record, "GET", "kuvo/artifacts/" + id, undefined, headers, 60000);
  assert.equal(output.status, 200, output.text);
  assert.ok(performance.now() - began < 60000, "It must leave time to confirm the trial.");
  assert.equal(output.json.versions.length, 5905);
  assert.equal(output.json.versions[0].n, 1);
  assert.equal(output.json.versions[0].edits, 2); // a later interleaved entry replaces it
  assert.equal(output.json.versions.at(-1).n, 5905);
  assert.equal(output.json.updated, Date.parse(updated) / 1000);
  assert.equal(output.json.pinned.by, "you"); // final header-only entry
  await child.stop();
  const db = new DatabaseSync(path.join(here.home, "artifacts/artifacts.db"), { readOnly: true });
  try {
    const scopes = db.prepare("SELECT name FROM scope WHERE kind = 'session' AND id = ? ORDER BY name").all(id);
    assert.deepEqual(scopes.map(row => row.name), ["ses_fixture", "ses_older_scope"]);
  } finally { db.close(); }
});
