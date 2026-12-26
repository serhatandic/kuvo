import { creemSetupProblem } from "./config.ts";
import type { Deps } from "./deps.ts";

export function isOwner(deps: Deps, email: string | null): boolean {
  return !!email && email === deps.config.ownerEmail;
}

/** What the owner turns on and off, each by itself: new paid rentals, and the work licence. */
export type Sale = "rentals" | "licence";

const COLUMN = { rentals: "new_rentals", licence: "licence_sales" } as const satisfies Record<Sale, string>;

/** Why this can't be sold yet, or null. The licence needs only its payments. */
export function openingProblem(deps: Deps, sale: Sale): string | null {
  if (deps.config.creem.mode === "test" && !deps.config.ownerTestRentals) {
    return "Payments are in test mode. Switch to live payments or enable owner-only testing on the server.";
  }
  const problem = creemSetupProblem(deps.config.creem, sale === "licence" ? "licence" : "sandbox");
  if (problem) return problem;
  if (deps.creem.keyRejected) return "Creem rejected the API key. Check the key and restart the account service.";
  if (sale === "rentals" && !deps.providers.enabled()) return "No rental provider is configured.";
  return null;
}

export function initOwnerSettings(deps: Deps): void {
  deps.db.run("INSERT OR IGNORE INTO owner_settings (id, feedback_since) VALUES (1, ?)", deps.clock.now());
  // Fail closed after a configuration change, even if a previous deployment was open.
  for (const sale of ["rentals", "licence"] as const) {
    deps.db.run(`UPDATE owner_settings SET ${COLUMN[sale]} = 'off' WHERE ${COLUMN[sale]} <> ? AND ${COLUMN[sale]} <> 'off'`,
      openingProblem(deps, sale) ? "off" : deps.config.creem.mode);
  }
}

// A single run creates one pause per provider. Identify the run by its first open row.
export function failureRun(deps: Deps) {
  return deps.db.get<{ id: string; reason: string; started_at: number }>(
    `SELECT id, reason, started_at FROM provider_pauses WHERE kind = 'failures' AND ended_at IS NULL
     ORDER BY started_at, id LIMIT 1`);
}

/** Turns a sale on or off. Rentals also end the failure run the owner saw. */
export function setSales(deps: Deps, sale: Sale, enabled: boolean, seenRun: string | null): boolean {
  if (enabled && openingProblem(deps, sale)) return false;
  return deps.db.transaction(() => {
    // An old Turn on or Reopen form must never dismiss a new failure run.
    if (sale === "rentals" && enabled && (failureRun(deps)?.id ?? null) !== seenRun) return false;
    if (!deps.db.run(`UPDATE owner_settings SET ${COLUMN[sale]} = ? WHERE id = 1`, enabled ? deps.config.creem.mode : "off")) return false;
    if (sale === "rentals" && enabled && seenRun) {
      deps.db.run("UPDATE provider_pauses SET ended_at = ? WHERE kind = 'failures' AND ended_at IS NULL", deps.clock.now());
    }
    return true;
  });
}

/** Who can buy it: all accounts, just the configured test owner, or nobody. */
export function salesAudience(deps: Deps, sale: Sale): "all" | string | null {
  if (!deps.db.get(`SELECT 1 FROM owner_settings WHERE id = 1 AND ${COLUMN[sale]} = ?`, deps.config.creem.mode)) return null;
  if (deps.config.creem.mode === "live") return "all";
  if (!deps.config.ownerTestRentals) return null;
  return deps.db.get<{ id: string }>("SELECT id FROM accounts WHERE email = ?", deps.config.ownerEmail)?.id ?? null;
}

/**
 * The mode a checkout must have been offered in (`holds.offered_in`) for its payment to count with the
 * rentals switch off: whoever was let buy and pays late still gets the sandbox. Null: none does.
 */
export function promisedMode(deps: Deps): "test" | "live" | null {
  return deps.config.creem.mode === "live" || deps.config.ownerTestRentals ? deps.config.creem.mode : null;
}

export function salesOpen(deps: Deps, sale: Sale, accountId: string | null): boolean {
  const audience = salesAudience(deps, sale);
  return audience === "all" || (audience !== null && audience === accountId);
}
