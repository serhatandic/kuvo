// The settings of a computer that comes through the bridge, which kept them in files: brought along
// whole, whenever it stops.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { write } from "./adapter.mjs";
import { chosen, settingsOf } from "./settings-store.mjs";

const files = {
  "box/approval.json": { fullAccess: true, last: "acceptEdits", since: 10 },
  "box/work.json": { keepsAwake: false },
  "box/agents-update-themselves.json": true,
  "browser/settings.json": { searchEngine: "kagi" },
};

test("settings the bridge kept survive a stop at any point", { timeout: 120000 }, async t => {
  const { computer } = await bench(t);
  const box = await computer("Studio");
  const file = name => path.join(box.home, name);
  for (const [name, kept] of Object.entries(files)) write(file(name), JSON.stringify(kept));
  const asThey = () => Object.keys(files).map(name => readFileSync(file(name), "utf8"));
  const before = asThey();
  const running = async use => {
    const resident = box.start();
    try { return await use(box.connect(await resident.ready())); } finally { await resident.stop(); }
  };
  const stopsAt = async (point, use = () => {}) => {
    const resident = box.start(undefined, { KUVO_TEST_SETTINGS_STOP: point });
    await (async () => use(box.connect(await resident.ready())))().catch(() => {});
    await resident.exited;
  };
  const confirmed = async (ask, fullAccess) => {
    const answer = await ask("GET", "kuvo/approval");
    assert.deepEqual([answer.json.fullAccess, answer.json.default], [fullAccess, "acceptEdits"], answer.text);
  };

  // It stops while they're brought in, and starts again.
  await stopsAt("before-commit:start");
  assert.deepEqual(chosen(box.home, "approval"), {});
  await running(ask => confirmed(ask, true));
  assert.equal(chosen(box.home, "work").keepsAwake, false);
  assert.equal(chosen(box.home, "agent-updates").themselves, true);
  assert.deepEqual(chosen(box.home, "browser"), { searchEngine: "kagi" });
  assert.deepEqual(asThey(), before);

  // Then each save is whole, or not there.
  let fullAccess = true;
  for (const [point, saved] of [["before-commit", false], ["after-commit", true]]) {
    for (let turn = 0; turn < 2; turn++) {
      await stopsAt(`${point}:approval`, ask => ask("PATCH", "kuvo/approval", { fullAccess: !fullAccess }));
      if (saved) fullAccess = !fullAccess;
      await running(ask => confirmed(ask, fullAccess));
      if (!saved) {
        await running(async ask => assert.equal((await ask("PATCH", "kuvo/approval", { fullAccess: !fullAccess })).status, 200));
        fullAccess = !fullAccess;
      }
    }
  }
  assert.deepEqual(asThey(), before);
});
