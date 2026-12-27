// Mail the service sends by itself (not sign-in codes, which someone is waiting for). Whatever has
// something to say writes the mail down, in the same transaction as what it tells of; the server's own
// timer sends it. So no mail is lost to a crash, and one that can't be sent holds up nothing else:
// not payments, not refunds, not the next person's mail.

import { DAY, MINUTE } from "./clock.ts";
import type { Deps } from "./deps.ts";
import { MailRefused, type Mail } from "./mail.ts";
import { offerEnded, offerStands } from "./waitlist.ts";

/** Sent this late, it still helps. (Resend remembers a key for a day: later than that, it may come twice.) */
const WORTH_SENDING = 3 * DAY;
/** How many go out in one round. */
const PER_ROUND = 10;
/** How long one ask may take before another may be made: longer than the mailer's own timeout. */
const ASKING = MINUTE;
const RETRY_MAX = DAY / 4;

/** Writes a mail down to be sent. `key` names what it tells of: the same one twice is one mail. */
export function post(deps: Deps, key: string, mail: Mail, about: { waitlist?: number; within?: number } = {}): void {
  const now = deps.clock.now();
  deps.db.run(
    "INSERT OR IGNORE INTO outbox (key, mail, waitlist, created_at, until_at, next_at) VALUES (?1, ?2, ?3, ?4, ?5, ?4)",
    key, JSON.stringify(mail), about.waitlist ?? null, now, now + (about.within ?? WORTH_SENDING),
  );
}

/**
 * One round: sends what's due, oldest first, and stops at the first that Resend doesn't answer (the
 * others would wait for it too: they go in the next round). Returns how many it asked for.
 */
export async function sendPost(deps: Deps): Promise<number> {
  const { db, clock } = deps;
  let asked = 0;
  while (asked < PER_ROUND) {
    const now = clock.now();
    const row = db.get<{ id: number; key: string; mail: string; waitlist: number | null; until_at: number; tries: number }>(
      "SELECT id, key, mail, waitlist, until_at, tries FROM outbox WHERE next_at <= ?1 OR until_at <= ?1 ORDER BY next_at, id LIMIT 1", now);
    if (!row) break;
    const drop = (sent: boolean) => db.transaction(() => {
      db.run("DELETE FROM outbox WHERE id = ?1", row.id);
      if (!sent && row.waitlist !== null) offerEnded(deps, row.waitlist, row.tries > 0);
    });
    if (row.until_at <= now || (row.waitlist !== null && !offerStands(deps, row.waitlist))) {
      if (row.waitlist === null) console.error(`a mail couldn't be sent for ${WORTH_SENDING / DAY} days and is given up`);
      drop(false);
      continue;
    }
    db.run("UPDATE outbox SET next_at = ?2, tries = tries + 1 WHERE id = ?1", row.id, now + ASKING);
    asked++;
    try {
      await deps.mailer.send({ ...(JSON.parse(row.mail) as Mail), idempotencyKey: row.key });
      drop(true);
    } catch (error) {
      const refusal = error instanceof MailRefused ? error.status : null;
      console.error(refusal === null ? "a mail couldn't be sent: no answer from the mail provider" : `a mail couldn't be sent: the mail provider answered ${refusal}`);
      // This address or this mail, and nothing was sent. (A key, a limit or an outage passes.)
      if (refusal !== null && refusal >= 400 && refusal < 500 && ![401, 403, 408, 409, 429].includes(refusal)) {
        row.tries++;
        drop(false);
        continue;
      }
      db.run("UPDATE outbox SET next_at = ?2 WHERE id = ?1", row.id, clock.now() + Math.min(RETRY_MAX, MINUTE * 2 ** Math.min(row.tries, 10)));
      break;
    }
  }
  return asked;
}
