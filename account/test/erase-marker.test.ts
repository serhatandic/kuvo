import assert from "node:assert/strict";
import { it } from "node:test";
import { admin, buy, call, creem, db, deliver, deps, setCapacity, signIn, useService } from "./http.ts";

useService({}, false);

const rental = (sandboxId: string) => db().get<{ provider: string; erase_requested: number }>("SELECT provider, erase_requested FROM rentals WHERE sandbox_id = ?", sandboxId);
const holdProvider = (holdId: string) => db().get<{ provider: string | null }>("SELECT provider FROM holds WHERE id = ?", holdId)!.provider;

it("a full refund of a sale placed with no provider leaves no erase order", async () => {
  await setCapacity(4);
  const token = await signIn("refunded@example.com");
  const { holdId, sandboxId, subscriptionId } = await buy(token, "starter");
  assert.equal(holdProvider(holdId), null);
  assert.equal(rental(sandboxId), undefined);
  await deliver(creem().setStatus(subscriptionId, "canceled"));
  assert.equal((await deliver(creem().refund(subscriptionId))).status, 200);
  assert.equal(rental(sandboxId), undefined);
  assert.ok(db().get("SELECT 1 FROM sandboxes WHERE id=? AND state='ended'",sandboxId));
});

it("a revoke with erase of a grant placed with no provider leaves no erase order", async () => {
  await setCapacity(4);
  const grantId = (await admin("POST", "/grants", { email: "revoked@example.com", plan: "starter" })).json.id;
  const token = await signIn("revoked@example.com");
  // A grant is no longer taken while rentals are off (there's nowhere to make it); one taken before
  // that is kept as it was: its hold names no provider.
  assert.equal((await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly" } })).json.error, "sales_paused");
  const place = deps().providers.place;
  deps().providers.place = () => "boat";
  const held = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly" } }).finally(() => { deps().providers.place = place; });
  assert.equal(held.status, 201, held.text);
  db().run("UPDATE holds SET provider = NULL WHERE id = ?1", held.json.id);
  assert.equal(holdProvider(held.json.id), null);
  const sandboxId: string = (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0].sandbox.id;
  assert.equal(rental(sandboxId), undefined);
  assert.equal((await admin("POST", `/grants/${grantId}/revoke`, { erase: true })).status, 200);
  assert.equal(rental(sandboxId), undefined);
  assert.ok(db().get("SELECT 1 FROM sandboxes WHERE id=? AND state='ended'",sandboxId));
});
