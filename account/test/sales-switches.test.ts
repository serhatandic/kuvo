// Rentals and the work licence are sold by two switches: every combination of them, live and in
// Creem's test mode, as buyers and the owner see it.
import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { openProviderPause } from "../src/pauses.ts";
import { setSales } from "../src/owner-settings.ts";
import { ADMIN_EMAIL, admin, boat, call, db, deps, freshIp, hold, pay, restart, setCapacity, signIn, useService } from "./http.ts";

const licenceCheckout = (token: string) => call("POST", "/v1/licence/checkout", { token, body: { billing: "monthly" }, ip: freshIp() });
const shown = async (token?: string) => (await call("GET", "/v1/availability", { token })).json;

for (const mode of ["live", "test"] as const) describe(`sales switches in ${mode} mode`, () => {
  useService({ OWNER_EMAIL: ADMIN_EMAIL, ...(mode === "test" ? { CREEM_MODE: "test", CREEM_API_KEY: "creem_test_fake", OWNER_TEST_RENTALS: "1" } : {}) }, true, true, undefined, false);

  for (const rentals of [false, true]) for (const licence of [false, true]) {
    it(`rentals ${rentals ? "on" : "off"}, licence ${licence ? "on" : "off"}`, async () => {
      await setCapacity(10);
      const owner = await signIn(ADMIN_EMAIL);
      const other = await signIn("other@example.test");
      assert.ok(setSales(deps(), "rentals", rentals, null));
      assert.ok(setSales(deps(), "licence", licence, null));
      await restart();
      // In test mode only the owner is sold anything.
      for (const [token, buys] of [[owner, true], [other, mode === "live"], [undefined, mode === "live"]] as const) {
        const view = await shown(token);
        assert.equal(view.sales, rentals && buys ? "open" : "paused");
        assert.ok(view.plans.every((p: any) => p.available === (rentals && buys) && p.paused === !(rentals && buys)));
        assert.equal(view.licence.onSale, licence && buys);
        // What 0.8.0-beta.104 reads: its button for the licence works only while sandboxes are on sale.
        assert.equal(view.licence.available, licence && rentals && buys);
        if (!token) continue;
        const sandbox = await hold(token, "starter");
        assert.equal(sandbox.json.error, rentals && buys ? undefined : "sales_paused");
        const work = await licenceCheckout(token);
        assert.equal(work.json.error, licence && buys ? undefined : "sales_paused");
        if (licence && buys) {
          await pay(work.json.checkoutUrl);
          assert.equal((await call("GET", "/v1/licence", { token })).json.active, true);
        }
      }
    });
  }
});

describe("the licence alone", () => {
  useService({ OWNER_EMAIL: ADMIN_EMAIL }, false, true, undefined, false);

  it("needs no rental provider, which rentals do", async () => {
    assert.equal(setSales(deps(), "rentals", true, null), false);
    assert.equal(setSales(deps(), "licence", true, null), true);
    await restart();
    const token = await signIn("work@example.test");
    assert.equal((await shown()).licence.onSale, true);
    assert.equal((await licenceCheckout(token)).status, 201);
  });
});

describe("what stops one and not the other", () => {
  useService({ OWNER_EMAIL: ADMIN_EMAIL }, true);

  it("a full quota, a paused provider and failed rentals never stop the licence; a pause of all sales does", async () => {
    await setCapacity(0);
    const token = await signIn("work@example.test");
    assert.equal((await hold(token, "starter")).json.error, "sold_out");
    assert.equal((await licenceCheckout(token)).status, 201);
    await setCapacity(10);
    for (const kind of ["balance", "failures"] as const) {
      openProviderPause(deps(), boat() ? "boat" : "", kind, "trouble");
      const view = await shown();
      assert.deepEqual([view.sales, view.licence.onSale], ["paused", true], kind);
      assert.equal((await licenceCheckout(token)).status, 201, kind);
      db().run("UPDATE provider_pauses SET ended_at = 1 WHERE ended_at IS NULL");
    }
    await admin("POST", "/pauses", { reason: "Disputes" });
    const view = await shown();
    assert.deepEqual([view.sales, view.licence.onSale], ["paused", false]);
    assert.equal((await licenceCheckout(token)).json.error, "sales_paused");
  });
});
