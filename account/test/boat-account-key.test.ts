// The service with boat's sandbox key but no account key (BOAT_ACCOUNT_KEY): its limits go
// unchecked, the admin hears it once a day, and nothing pauses sales.
import assert from "node:assert/strict";
import { it, mock } from "node:test";
import { openProviderPause } from "../src/pauses.ts";
import { clearAlert, raiseAlert } from "../src/spikes.ts";
import { ADMIN_EMAIL, boat, call, checkAccess, clock, deps, mail, MINUTE, minuteJob, overview, setCapacity, useService } from "./http.ts";

useService({ BOAT_ACCOUNT_KEY: "" }, true);

it("without an account key the limits go unchecked: one alert, said plainly, and sales go on", async () => {
  await setCapacity(4);
  const onSale = async () => (await call("GET", "/v1/availability")).json.plans.some((p: any) => p.available === true);
  const alertMails = () => mail.to(ADMIN_EMAIL).filter(m => m.subject === "Kuvo Account: boat account key not set: limits unchecked");
  // A pause opened while the limits couldn't be read ends by itself: no key is no reason to stop sales.
  openProviderPause(deps(), "boat", "refused", "Boat limits could not be checked", "limits_unreadable");
  const lines: string[] = [];
  const warned: string[] = [];
  const warn = mock.method(console, "warn", (...args: unknown[]) => { warned.push(args.map(String).join(" ")); });
  const error = mock.method(console, "error", (...args: unknown[]) => { lines.push(args.map(String).join(" ")); });
  try { await checkAccess(); } finally { error.mock.restore(); }
  assert.match(lines.join("\n"), /boat: BOAT_ACCOUNT_KEY isn't set, so boat's limits, funds and start rates go unchecked/);
  try {
    await minuteJob();
    for (let i = 0; i < 60; i++) { clock.advance(MINUTE); await minuteJob(); }
  } finally { warn.mock.restore(); }
  assert.deepEqual(warned.filter(l => l.startsWith("alert (provider_scope)")), ["alert (provider_scope): boat account key not set: limits unchecked"], "logged once, not every minute");
  assert.equal(alertMails().length, 1, "one alert, mailed at most daily");
  const seen = await overview();
  assert.deepEqual(seen.alerts.map((a: any) => [a.kind, a.summary]), [["provider_scope", "boat account key not set: limits unchecked"]]);
  assert.deepEqual(seen.providerPauses.filter((p: any) => p.endedAt === null), []);
  assert.equal(await onSale(), true);
  // The sandbox key never reads the account, and the account isn't read with anything else.
  assert.equal(boat().calls.some(c => ["/limits", "/me", "/api-keys"].includes(c.path)), false);
});

it("an alert is logged when it opens, changes or clears, not on every check", async () => {
  const lines: string[] = [];
  const warn = mock.method(console, "warn", (...args: unknown[]) => { lines.push(args.map(String).join(" ")); });
  try {
    for (let i = 0; i < 5; i++) { clock.advance(MINUTE); await raiseAlert(deps(), "volume_spike", "a rush", "text"); }
    await raiseAlert(deps(), "volume_spike", "a bigger rush", "text");
    clearAlert(deps(), "volume_spike");
    clearAlert(deps(), "volume_spike");
    await raiseAlert(deps(), "volume_spike", "a bigger rush", "text");
  } finally { warn.mock.restore(); }
  assert.deepEqual(lines, [
    "alert (volume_spike): a rush",
    "alert (volume_spike): a bigger rush",
    "alert (volume_spike): cleared",
    "alert (volume_spike): a bigger rush",
  ]);
});
