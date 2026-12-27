// The database, provider and read queue run separately in rental-lifecycle.
// Here the same decision functions see many orders of events at little cost.
import { strict as assert } from "node:assert";
import { it } from "node:test";
import { DAY } from "../src/clock.ts";
import type { CreemStatus } from "../src/creem.ts";
import { diskDecision, ledger, subscriptionTerm } from "../src/rental-term.ts";
import { nextCheck, REVIEW_AFTER } from "../src/rental-checks.ts";

it("4096 histories of 60 days respect payments, export time, admission and escalation", () => {
  let seed = 0x1c281f;
  function pick(n: number) {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return Math.floor(n * seed / 2**32);
  }
  const counts = { deleted: 0, alerted: 0, paid: 0, restarted: 0 };
  for (let run = 0; run < 4096; run++) {
    // The oracle knows about a payment as soon as the buyer makes it.
    // The service may first hear of it weeks later, or lose the event.
    let paid = 3 * DAY, confirmed = paid;
    let status: CreemStatus = "active", invoice: number | null = paid;
    let saved = { until: paid as number | null, offered: null as number | null,
      since: null as number | null, attempts: 0, next: 0, alerted: false };
    let firstOffer: number | null = null, unresolved: number | null = null;
    let online = true, id = true, stopped = false, ready = false, pending = false, queued = false;
    const events = [
      (now: number) => { paid = Math.max(now, paid) + 5 * DAY; pending = false; },
      () => { status = "active"; invoice = paid; queued = true; },
      () => { online = !online; },
      () => { saved = JSON.parse(JSON.stringify(saved)); queued = false; counts.restarted++; },
      () => { id = !id; },
      () => { stopped = true; },
      () => { ready = true; },
      () => { status = "canceled"; },
      () => { status = "unpaid"; },
      () => { status = "scheduled_cancel"; invoice = paid + 30 * DAY; },
      () => { status = "past_due"; },
      () => { pending = !pending; },
      () => { invoice = null; },
      () => { queued = false; },
    ];
    for (let step = 3; step < 183; step++) {
      const now = step * DAY / 3;
      // Three observations a day, including quiet ticks and an occasional
      // read that started before the quiet day finished.
      events[pick(events.length + 8)]?.(now);
      const started = pick(4) ? now : now - DAY;
      const canRead = online && !queued;
      if (canRead && (pick(5) === 0 || saved.offered !== null)) {
        const charges = ledger([{ id: "p", subscriptionId: "s", status: "paid", amountPaid: 1,
          periodStart: 0, periodEnd: paid, createdAt: null }], "s");
        confirmed = charges.until!;
      }
      const term = subscriptionTerm({ status, periodStart: 0, periodEnd: invoice }, saved.until, now, confirmed);
      if (term.renewed) saved.offered = firstOffer = null;
      saved.until = term.periodEnd;
      const action = diskDecision({
        paid: term.state === "paid", ended: term.state === "ended", machine: id,
        stopped, ready, offered: saved.offered, main: false,
      }, now, canRead && !pending ? started : null);

      if (action === "work") {
        assert.ok(now < paid, "no compute beyond a settled period");
        counts.paid++;
        saved.offered = firstOffer = null;
        stopped = ready = false;
      }
      if (action === "offer") {
        assert.ok(id && stopped && ready && now >= confirmed);
        firstOffer = saved.offered = now;
      }
      if (action === "delete") {
        assert.ok(now >= paid && !pending && !queued && online, "paid or unresolved disk");
        assert.ok(firstOffer !== null && started >= firstOffer + 4 * DAY, "export window and quiet day");
        counts.deleted++;
        break;
      }
      if (action === "wait" || action === "billing" || action === "check") {
        unresolved ??= now;
        if (now >= saved.next) {
          saved.since ??= now;
          saved.next = nextCheck(now, saved.since, saved.attempts++);
          if (!saved.alerted && now >= saved.since + REVIEW_AFTER) { saved.alerted = true; counts.alerted++; }
        }
        assert.ok(now < unresolved + 14 * DAY || saved.alerted, "unresolved without escalation");
      } else {
        saved.since = unresolved = null;
        saved.alerted = false;
        saved.attempts = saved.next = 0;
      }
    }
  }
  // None of the four checks should pass simply because its event never ran.
  for (const count of Object.values(counts)) assert.ok(count > 100);
});
