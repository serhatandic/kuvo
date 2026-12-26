// The settings of a computer that updates from a version that kept them in files: brought along
// whole, whenever it stops, and still there for a computer that goes back.
import assert from "node:assert/strict";
import { readFileSync, rmSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { write } from "./adapter.mjs";
import { chosen, settingsOf } from "./settings-store.mjs";

const approvals = "box/approval.json";
const settings = "box/kuvo-settings-v1.json";
const older = {
  "0.8.0-beta.102": {
    [settings]: { branch_prefix: "sam/", permissions: [{ action: "webfetch", resource: "*", effect: "deny" }], unknown: { later: 1 } },
    "box/kuvo-settings-v1-migrated": "",
    [approvals]: { fullAccess: true, last: "acceptEdits", since: 10 },
    "box/new-sessions.json": { thinking: "high" },
    "box/work.json": { keepsAwake: false },
    "box/agents-update-themselves.json": true,
    "agents/early-versions.json": { all: true },
  },
  "0.8.0-beta.103": {
    [settings]: { branch_prefix: "sam/", permissions: [{ action: "webfetch", resource: "*", effect: "deny" }], unknown: { later: 1 } },
    "box/kuvo-settings-v1-migrated": "",
    [approvals]: { fullAccess: true, otherComputers: true, everywhere: "askFirst", own: "acceptEdits", last: "acceptEdits", since: 10 },
    "box/new-sessions.json": { agent: "codex-cli", thinking: "high", last: { providerID: "codex-cli", id: "gpt-test" } },
    "box/work.json": { keepsAwake: false },
    "box/pins.json": { formatVersion: 1, pins: { bot_a: 0, bot_b: false, later_kind: "kept" } },
    "box/agents-update-themselves.json": true,
    "agents/early-versions.json": { all: true, except: ["codex"] },
    "browser/settings.json": { searchEngine: "kagi" },
    "box/kuvo-updates.json": { betas: true },
    "box/setup-choices.json": { formatVersion: 1, setup: "", agreed: {}, before: ["agent"] },
    "box/choices-before.json": { formatVersion: 1, choices: { agent: "codex-cli" } },
  },
};

for (const [version, files] of Object.entries(older)) {
  test(`settings kept by ${version} survive a stop at any point, going back and updating again`, { timeout: 120000 }, async t => {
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

    // It stops while they're brought in, starts again, and can still go back.
    write(file("run/test-storage-trial"), "versions/older/bin");
    await stopsAt("before-commit:start");
    assert.deepEqual(chosen(box.home, "approval"), {});
    assert.deepEqual(asThey(), before);
    await running(async ask => {
      await confirmed(ask, true);
      const updates = (await ask("GET", "kuvo/settings/updates")).json;
      assert.equal(updates.groups.flatMap(group => group.rows).find(row => row.id === "agent-versions").value, "early");
      assert.equal(chosen(box.home, "new-sessions").thinking, "high");
      assert.deepEqual(settingsOf(box.home), files[settings]);
      assert.deepEqual((await ask("GET", "kuvo/config")).json.permissions, files[settings].permissions);
      if (files["box/pins.json"]) {
        assert.deepEqual(chosen(box.home, "pins"), files["box/pins.json"].pins);
        assert.deepEqual([chosen(box.home, "browser"), chosen(box.home, "updates")], [files["browser/settings.json"], files["box/kuvo-updates.json"]]);
        assert.deepEqual([chosen(box.home, "setup-choices").before, chosen(box.home, "choices-before")], [["agent"], { agent: "codex-cli" }]);
      }
      // The version it can go back to wouldn't know Full Access was taken away: said, not lost.
      const refused = await ask("PATCH", "kuvo/approval", { fullAccess: false });
      assert.equal(refused.status, 503, refused.text);
      assert.match(refused.json.message, /still checking its update on this computer\. Try again in a few minutes\./);
      await confirmed(ask, true);
      const allowed = await ask("PATCH", "kuvo/config", { changes: [{ path: ["permissions"], value: [] }] });
      assert.equal(allowed.status, 409, allowed.text);
      assert.deepEqual(settingsOf(box.home), files[settings]);
    });
    assert.deepEqual(asThey(), before);

    // It went back, Full Access was taken away there, and it updates again.
    write(file(approvals), JSON.stringify({ ...files[approvals], fullAccess: false }));
    write(file(settings), JSON.stringify({ ...files[settings], branch_prefix: "back/" }));
    await running(async ask => {
      await confirmed(ask, false);
      assert.equal(settingsOf(box.home).branch_prefix, "back/");
    });
    rmSync(file("run/test-storage-trial"));

    // Then each save is whole, or not there.
    let fullAccess = false;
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
    await stopsAt("before-commit:settings", ask => ask("PATCH", "kuvo/config", { changes: [{ path: ["branch_prefix"], value: "new/" }] }));
    assert.equal(settingsOf(box.home).branch_prefix, "back/");
    await stopsAt("after-commit:settings", ask => ask("PATCH", "kuvo/config", { changes: [{ path: ["branch_prefix"], value: "new/" }] }));
    await running(async () => assert.deepEqual(settingsOf(box.home), { ...files[settings], branch_prefix: "new/" }));
  });
}
