// A sale made while rentals were off names no provider. A full refund or a revoke with erase must
// still leave its erase mark, in a rental row under the column's default provider, so the machine
// a later minute job could make for it is deleted rather than kept for export.
import assert from "node:assert/strict";
import { it } from "node:test";
import { admin, buy, call, creem, db, deliver, setCapacity, signIn, useService } from "./http.ts";

useService({}, false);

const rental = (sandboxId: string) => db().get<{ provider: string; erase_requested: number }>("SELECT provider, erase_requested FROM rentals WHERE sandbox_id = ?", sandboxId);
const holdProvider = (holdId: string) => db().get<{ provider: string | null }>("SELECT provider FROM holds WHERE id = ?", holdId)!.provider;

it("a full refund of a sale placed with no provider writes the erase mark", async () => {
  await setCapacity(4);
  const token = await signIn("refunded@example.com");
  const { holdId, sandboxId, subscriptionId } = await buy(token, "starter");
  assert.equal(holdProvider(holdId), null);
  assert.equal(rental(sandboxId), undefined);
  await deliver(creem().setStatus(subscriptionId, "canceled"));
  assert.equal((await deliver(creem().refund(subscriptionId))).status, 200);
  assert.deepEqual({ ...rental(sandboxId) }, { provider: "boat", erase_requested: 1 });
});

it("a revoke with erase of a grant placed with no provider writes the erase mark", async () => {
  await setCapacity(4);
  const grantId = (await admin("POST", "/grants", { email: "revoked@example.com", plan: "starter" })).json.id;
  const token = await signIn("revoked@example.com");
  const held = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "monthly" } });
  assert.equal(held.status, 201, held.text);
  assert.equal(holdProvider(held.json.id), null);
  const sandboxId: string = (await call("GET", "/v1/subscriptions", { token })).json.subscriptions[0].sandbox.id;
  assert.equal(rental(sandboxId), undefined);
  assert.equal((await admin("POST", `/grants/${grantId}/revoke`, { erase: true })).status, 200);
  assert.deepEqual({ ...rental(sandboxId) }, { provider: "boat", erase_requested: 1 });
});
