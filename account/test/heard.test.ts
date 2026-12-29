// "How did you hear about Kuvo?": asked once, after an account's first purchase, and kept as totals
// that say nothing of whose answer it was or when it came.
import assert from "node:assert/strict";
import { it } from "node:test";
import { admin, buy, call, clock, DAY, db, deliver, endPeriod, hold, HOUR, minuteJob, overview, paid, pay, registerMachine, setCapacity, signIn, useService } from "./http.ts";

useService({}, true);

const stands = async (token: string, id: string) => (await call("GET", `/v1/holds/${id}`, { token })).json;
const answers = (token: string, id: string, body: unknown) => call("POST", `/v1/holds/${id}/heard`, { token, body });
const heard = async () => (await overview()).heardFrom;

async function buyLicence(token: string): Promise<string> {
  const checkout = await call("POST", "/v1/licence/checkout", { token, body: { billing: "monthly" } });
  assert.equal(checkout.status, 201, checkout.text);
  await pay(checkout.json.checkoutUrl);
  return checkout.json.requestId;
}

it("a first purchase may be asked about once, and only its total is kept", async () => {
  await setCapacity(40);
  const token = await signIn("first@example.com");
  const held = (await hold(token, "pro")).json;
  assert.equal("askHeard" in await stands(token, held.id), false, "not while it's being paid");
  assert.equal((await answers(token, held.id, { answer: "x" })).status, 204);
  assert.deepEqual(await heard(), [], "nothing is counted for what isn't paid");
  await paid(token, held);
  assert.deepEqual(await stands(token, held.id), { id: held.id, state: "paid", askHeard: true });

  const stranger = await signIn("stranger@example.com");
  assert.equal((await answers(stranger, held.id, { answer: "x" })).status, 204);
  assert.equal((await call("POST", `/v1/holds/${held.id}/heard`, { body: { answer: "x" } })).status, 401);
  assert.deepEqual(await heard(), [], "nobody answers for someone else");

  assert.equal((await answers(token, held.id, { answer: "youtube" })).status, 204);
  assert.deepEqual(await stands(token, held.id), { id: held.id, state: "paid" });
  // Sent again after its answer got lost, or changed: it was counted.
  assert.equal((await answers(token, held.id, { answer: "youtube" })).status, 204);
  assert.equal((await answers(token, held.id, { answer: "github" })).status, 204);
  assert.deepEqual(await heard(), [{ answer: "youtube", product: "pro", count: 1 }]);

  // The next one isn't asked about.
  const licence = await signIn("licence@example.com");
  const first = await buyLicence(licence);
  assert.equal((await stands(licence, first)).askHeard, true);
  const second = await buy(licence, "starter");
  assert.equal((await stands(licence, second.holdId)).askHeard, undefined);
  assert.equal((await answers(licence, second.holdId, { answer: "x" })).status, 204);
  assert.deepEqual(await heard(), [{ answer: "youtube", product: "pro", count: 1 }]);
});

it("several at once are one purchase, and it can't be answered a day later", async () => {
  await setCapacity(40);
  const token = await signIn("several@example.com");
  const held = await call("POST", "/v1/holds", { token, body: { plan: "starter", billing: "yearly", count: 3 } });
  await pay(held.json.checkoutUrl);
  assert.equal((await stands(token, held.json.id)).askHeard, true);
  assert.deepEqual((await overview()).salesByDay, [{ day: "2026-12-01", product: "starter", sales: 1 }]);
  clock.advance(DAY + HOUR);
  assert.equal((await stands(token, held.json.id)).askHeard, undefined);
  assert.equal((await answers(token, held.json.id, { answer: "x" })).status, 204);
  assert.deepEqual(await heard(), []);
});

it("what was given isn't a purchase, and bringing a sandbox back isn't a new one", async () => {
  await setCapacity(40);
  assert.equal((await admin("POST", "/grants", { email: "given@example.com", plan: "pro" })).status, 201);
  const given = await signIn("given@example.com");
  const granted = await call("POST", "/v1/holds", { token: given, body: { plan: "pro", billing: "monthly" } });
  assert.equal(granted.json.state, "paid");
  assert.equal((await stands(given, granted.json.id)).askHeard, undefined);

  const token = await signIn("back@example.com");
  const bought = await buy(token, "pro");
  await call("POST", `/v1/rentals/${bought.sandboxId}/bind`, { token, body: { setupId: "setup-paid" } });
  await minuteJob();
  await registerMachine(bought.sandboxId);
  await deliver(endPeriod(bought.subscriptionId));
  await minuteJob();
  const back = await call("POST", "/v1/holds", { token, body: { plan: "pro", billing: "monthly", resubscribe: bought.sandboxId } });
  assert.equal(back.status, 201, back.text);
  await pay(back.json.checkoutUrl);
  assert.equal((await stands(token, back.json.id)).state, "paid");
  assert.equal((await stands(token, back.json.id)).askHeard, undefined);
  assert.deepEqual((await overview()).salesByDay.map((row: any) => row.sales), [1], "one purchase, brought back");
});

it("typed words are counted as they're meant, without an address in them", async () => {
  await setCapacity(80);
  const says = async (name: string, body: unknown) => {
    const token = await signIn(`${name}@example.com`);
    const answer = await answers(token, (await buy(token, "starter")).holdId, body);
    return answer.status;
  };
  assert.equal(await says("one", { answer: "other", words: "The Changelog  podcast " }), 204);
  assert.equal(await says("two", { answer: "other", words: "the changelog\tPodcast" }), 204);
  assert.equal(await says("three", { answer: "other" }), 204);
  assert.equal(await says("four", { answer: "other", words: "ask me at me@example.org" }), 204);
  assert.equal(await says("five", { answer: "other", words: "ü".repeat(60) }), 204);
  assert.equal(await says("six", { answer: "other", words: "a".repeat(61) }), 400);
  assert.equal(await says("seven", { answer: "x", words: "a thread" }), 400);
  assert.equal(await says("eight", { answer: "somewhere" }), 400);
  assert.equal(await says("nine", { answer: "other", words: 7 }), 400);
  assert.deepEqual(await heard(), [
    { answer: "other", product: "starter", count: 2 },
    { answer: "other", words: "the changelog podcast", product: "starter", count: 2 },
    { answer: "other", words: "ü".repeat(60), product: "starter", count: 1 },
  ]);
});

it("the totals keep no account, no time and no order", () => {
  const columns = db().all<{ name: string }>("SELECT name FROM pragma_table_info('heard_from')").map((column) => column.name);
  assert.deepEqual(columns, ["answer", "words", "product", "count"]);
  assert.throws(() => db().all("SELECT rowid FROM heard_from"), /no such column/);
});
