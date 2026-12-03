// The resident device writer and a separate link writer share the actual on-disk record.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, readJSON, request, scratch, startBox, write } from "./adapter.mjs";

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
test("a device save refuses an unreadable link and leaves its bytes alone", { skip: binary.typescript }, async t => {
  const { link, pair } = await linkedMachine(t);
  write(link, "{");
  const refused = await pair(3);
  assert.equal(refused.status, 409, refused.text);
  assert.match(refused.json.message, /link\.json/);
  assert.equal(fs.readFileSync(link, "utf8"), "{");
});
