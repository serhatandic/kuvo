// The resident device writer and a separate link writer share the actual on-disk record.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, readJSON, request, scratch, startBox, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { releasedFixture } from "./released-pack.mjs";
import { readSetup } from "./setup-store.mjs";

const binary = boxBinary();
const key = n => Buffer.alloc(32, n).toString("base64url");

async function linkedMachine(t) {
  const root = fs.realpathSync(scratch());
  const home = path.join(root, "box");
  privateHome(home);
  const relay = await localRelay();
  let box;
  t.after(async () => {
    if (box) await box.stop();
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true });
  });
  write(path.join(home, "folder-version.json"), JSON.stringify({ version: 23 }));
  // A machine awaits enrollment but already knows its relay and identity.
  write(path.join(root, ".kuvo-code-adding"), "");
  // During an update an earlier writer can still own the file.
  write(path.join(home, "run", "test-storage-trial"), "versions/earlier/bin");
  const link = path.join(home, "run", "link.json");
  write(link, JSON.stringify({ key: key(1), secret: key(2), relay: relay.url, phones: [] }));
  box = startBox({ binary, home, env: isolatedEnv(root), relay });
  const record = await box.ready();
  const from = { "x-kuvo-from": "app" };
  assert.equal((await request(record, "GET", "kuvo/phones", undefined, from)).status, 200);
  return { link, pair: n => request(record, "POST", "kuvo/devices/pair",
    { key: key(n), kind: "desktop", name: "Desktop" }, from) };
}

test("pairing a device keeps a link change made since the resident loaded", async t => {
  const { link, pair } = await linkedMachine(t);
  // Another writer holds the shared legacy folder lock while it updates this field.
  const lock = path.join(path.dirname(link), ".link.lock");
  fs.mkdirSync(lock);
  const marker = path.join(lock, `owner-${process.pid}-0123456789abcdef`);
  fs.writeFileSync(marker, "");
  try {
    const draft = link + ".test-draft";
    fs.writeFileSync(draft, JSON.stringify({ ...readJSON(link), other: { kept: true } }));
    fs.renameSync(draft, link);
  } finally {
    fs.unlinkSync(marker);
    fs.rmdirSync(lock);
  }
  const paired = await pair(3);
  assert.equal(paired.status, 200, paired.text);
  const saved = readJSON(link);
  assert.deepEqual(saved.other, { kept: true });
  assert.ok(saved.phones.some(phone => phone.key === key(3) && phone.pairing === paired.json.pairing));
});


// This is the stricter Rust durability policy, not the old reference's recovery policy.
test("a device save refuses an unreadable link and leaves its bytes alone", async t => {
  const { link, pair } = await linkedMachine(t);
  write(link, "{");
  const refused = await pair(3);
  assert.equal(refused.status, 409, refused.text);
  assert.match(refused.json.message, /link\.json/);
  assert.equal(fs.readFileSync(link, "utf8"), "{");
});

// A previous resident must be able to read and change the *whole* setup
// again before confirmation. Each of the three programs really writes here.
for (const beta of [49, 103, 104]) test(`the setup survives a trial, a change on beta.${beta} and another update`, { timeout: 120000 }, async t => {
  const previous = beta === 49 ? releasedFixture("kuvo-link.js") : process.env[`KUVO_CONFORMANCE_BETA${beta}_BOX_BIN`];
  assert.ok(previous, `Supply the beta.${beta} program for the setup rollback`);
  const older = boxBinary(previous);
  assert.notEqual(older.file, binary.file);
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Lab", older);
  const file = path.join(lab.home, "run/link.json"), trial = path.join(lab.home, "run/test-storage-trial");
  async function open(version, pair) {
    const run = lab.start(version), ask = lab.connect(await run.ready());
    try {
      const setup = await ask("GET", "kuvo/setup");
      assert.equal(setup.status, 200, setup.text);
      if (pair) {
        const reply = await ask("POST", "kuvo/devices/pair", { key: key(pair), kind: "desktop", name: "Desk" }, { "x-kuvo-from": "app" });
        assert.equal(reply.status, 200, reply.text);
      }
      return setup.json.setup;
    } finally { await run.stop(); }
  }
  const id = await open(older, 5);
  write(trial, "earlier");
  assert.equal(await open(binary), id);
  const during = readJSON(file);
  assert.equal(during.formatVersion, 1);
  assert.ok(during.leadership["1"].d && during.shared.membershipAndAccess);
  assert.ok(fs.existsSync(path.join(lab.home, "run/setup.db")));
  fs.unlinkSync(trial);
  assert.equal(await open(older, 6), id);
  const changed = readJSON(file);
  assert.ok(changed.phones.some(row => row.key === key(6)));
  assert.equal(await open(binary), id);
  assert.equal(readJSON(file).formatVersion, 2);
  const after = readSetup(file);
  assert.deepEqual(after.leadership, changed.leadership);
  // What the older one saved is what this one goes on from. The one change since: an app let in by
  // an earlier version names no computer that did, so its access ends once and it pairs again.
  assert.deepEqual(after.phones, []);
  const { sequence, value } = changed.shared.membershipAndAccess;
  value.devices.phones = [];
  assert.deepEqual(after.shared.membershipAndAccess, { sequence: sequence + 1, value });
});
