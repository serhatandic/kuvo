import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { ADMIN_EMAIL, accounts, clock, hold, HOUR, mail, matches, overview, setCapacity, useService } from "./http.ts";

// The thresholds come from settings: here, alert above 3 new accounts checking out in an hour,
// with the checkouts-an-hour line out of the way.
useService({ SPIKE_NEW_ACCOUNTS_PER_HOUR: "3", SPIKE_CHECKOUTS_PER_HOUR: "100" });

describe("spike settings", () => {
  it("a volume spike of new accounts checking out alerts, and older accounts don't count as new", async () => {
    await setCapacity(40);
    const old = await accounts(3, "old");
    clock.advance(2 * HOUR);
    // Accounts made two hours ago check out: they aren't new.
    for (const t of old) assert.equal((await hold(t, "starter")).status, 201);
    assert.deepEqual((await overview()).alerts, []);

    const fresh = await accounts(4, "new");
    for (const t of fresh.slice(0, 3)) assert.equal((await hold(t, "starter")).status, 201);
    assert.deepEqual((await overview()).alerts, []);
    assert.equal((await hold(fresh[3]!, "starter")).status, 201);
    matches(await overview(), { pauses: [], alerts: [{ kind: "volume_spike" }] });
    assert.match(mail.to(ADMIN_EMAIL)[0]!.subject, /4 new accounts checking out/);
  });
});
