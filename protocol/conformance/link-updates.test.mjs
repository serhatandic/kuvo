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
  // (Beta.49 kept its logins otherwise.)
  const logins = [], app = { "x-kuvo-from": "app" };
  const password = name => ({ password: `rollback-fixture-${name}` });
  async function adds(ask, name) {
    if (beta === 49) return;
    const reply = await ask("POST", "kuvo/vault/items", { kind: "login", name, sites: ["example.test"], values: password(name) }, app);
    assert.equal(reply.status, 200, reply.text);
    logins.push(name);
  }
  async function hasThemAll(ask) {
    if (!logins.length) return;
    const reply = await ask("GET", "kuvo/vault", undefined, app);
    assert.equal(reply.status, 200, reply.text);
    assert.deepEqual(reply.json.items.map(item => item.name).sort(), logins.toSorted());
    for (const { id, name } of reply.json.items) {
      assert.equal((await ask("POST", `kuvo/vault/items/${id}/same`, { values: password(name) }, app)).json?.same, true, name);
    }
  }
  async function open(version, { pair, adding } = {}) {
    const run = lab.start(version), ask = lab.connect(await run.ready());
    try {
      const setup = await ask("GET", "kuvo/setup");
      assert.equal(setup.status, 200, setup.text);
      if (pair) {
        const reply = await ask("POST", "kuvo/devices/pair", { key: key(pair), kind: "desktop", name: "Desk" }, app);
        assert.equal(reply.status, 200, reply.text);
      }
      if (adding) await adds(ask, adding);
      await hasThemAll(ask);
      return setup.json.setup;
    } finally { await run.stop(); }
  }
  const id = await open(older, { pair: 5, adding: "Before" });
  write(trial, "earlier");
  assert.equal(await open(binary, { adding: "On trial" }), id);
  const during = readJSON(file);
  assert.equal(during.formatVersion, 1);
  assert.ok(during.leadership["1"].d && during.shared.membershipAndAccess);
  assert.ok(fs.existsSync(path.join(lab.home, "run/setup.db")));
  fs.unlinkSync(trial);
  assert.equal(await open(older, { pair: 6, adding: "While back" }), id);
  const changed = readJSON(file);
  assert.ok(changed.phones.some(row => row.key === key(6)));
  assert.equal(await open(binary, { pair: 7 }), id);
  assert.equal(readJSON(file).formatVersion, 2);
  const after = readSetup(file);
  assert.deepEqual(after.leadership, changed.leadership);
  // (An app the earlier one let in, without saying by which computer, comes in once more by itself.)
  const computers = link => { const { devices, ...rest } = link.shared.membershipAndAccess.value; return { ...rest, removed: devices.removed }; };
  assert.deepEqual(computers(after), computers(changed));
  assert.deepEqual(after.shared.membershipAndAccess.value.devices.phones.map(row => row.key), [key(7)]);
  // (It goes on from what the older one saved: one change ends the apps it let in, one lets this one in.)
  assert.equal(after.shared.membershipAndAccess.sequence, changed.shared.membershipAndAccess.sequence + 2);

  // Somebody puts the earlier one back by hand once nothing goes back to it: it leaves the setup alone.
  if (beta === 49) return;
  assert.equal(await open(binary, { adding: "Confirmed" }), id);
  const small = fs.readFileSync(file), kept = readSetup(file);
  const back = lab.start(older);
  assert.notEqual((await back.exited).code, 0);
  assert.match(back.log(), /link state/i);
  assert.deepEqual(fs.readFileSync(file), small);
  assert.deepEqual(readSetup(file), kept);
  assert.equal(await open(binary), id);
});
