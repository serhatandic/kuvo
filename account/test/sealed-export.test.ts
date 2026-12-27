import assert from "node:assert/strict";
import { it } from "node:test";
import { boat, buy, call, creem, deliver, mail, minuteJob, setCapacity, signIn, startSignIn, useService } from "./http.ts";

useService({}, true);

it("only the purchasing setup gets a sealed export and old boxes receive an explicit refusal", async () => {
  await setCapacity(2);
  const email = "sealed@example.test", setupId = "set_abcdefghijklmnopqrstuv";
  const signed = await startSignIn(email);
  const verified = await call("POST", "/v1/signin/verify", { body: {
    challengeId: signed.json.challengeId, code: mail.codeFor(email), label: "Owner", setupId, holder: "h".repeat(43),
  } });
  assert.equal(verified.status, 200);
  const token = verified.json.token;
  const { sandboxId, subscriptionId } = await buy(token, "starter");
  const path = "/v1/rentals/" + sandboxId;
  assert.equal((await call("POST", path + "/bind", { token, body: { setupId } })).status, 200);
  await minuteJob();
  await deliver(creem().setStatus(subscriptionId, "canceled"));
  await minuteJob();
  boat().exportSealed = true;
  boat().exportGenerations = 7;
  const get = (format: string, session = token) => call("GET", path + "/export?format=" + format, { token: session });
  const old = await get("chunks-v1");
  assert.equal(old.status, 426);
  assert.ok(old.json.error === "export_update_required" && !old.json.entries);
  const other = await get("chunks-v2", await signIn(email));
  assert.equal(other.status, 403);
  assert.ok(!other.json.entries);
  const current = await get("chunks-v2");
  assert.equal(current.status, 200);
  assert.equal(current.json.expiresInSeconds, 3600);
  assert.equal(current.headers.get("cache-control"), "no-store");
  assert.ok(current.json.inventory?.url.startsWith(boat().base + "/chains/chain_0/inventory-6.json.zst?"));
  assert.ok(current.json.inventory.snapshotId === current.json.entries.at(-1).seal.snapshotId);
  const entries = current.json.entries;
  assert.equal(entries.length, 7);
  assert.ok(entries[0].seal.snapshotId === "image-0" && entries[2].seal.snapshotId === "image-2");
  assert.equal(new Set(entries.map((e: any) => e.seal?.snapshotId)).size, 7);
  for (const entry of entries) {
    assert.ok(typeof entry.seal?.key === "string" && Buffer.from(entry.seal.key, "base64").length === 32);
    assert.ok(entry.chunks.every((chunk: any) => chunk.url.includes("/" + entry.seal.snapshotId + "/")));
    assert.ok(!old.text.includes(entry.seal.key) && !other.text.includes(entry.seal.key));
  }
  boat().exportMissingKey = true;
  const incomplete = await get("chunks-v2");
  assert.ok(incomplete.status >= 400 && !incomplete.json?.entries);
  assert.ok(incomplete.json.error === "export_key_missing");
  boat().exportMissingKey = false;
  boat().exportUnknownPath = true;
  assert.ok((await get("chunks-v2")).json.error === "export_key_missing");
  boat().exportUnknownPath = false;
  boat().staleInventory = true;
  const stale = await get("chunks-v2");
  assert.ok(stale.status >= 400 && !stale.json?.entries);
  boat().staleInventory = false;
  boat().exportSealed = false;
  assert.equal((await get("chunks-v1")).status, 200);
  const plain = await get("chunks-v2");
  assert.equal(plain.status, 200);
  assert.ok(plain.json.entries.every((entry: any) => !entry.seal));
});
