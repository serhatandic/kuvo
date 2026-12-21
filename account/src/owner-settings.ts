import { creemSetupProblem } from "./config.ts";
import type { Deps } from "./deps.ts";

export function isOwner(deps: Deps, email: string | null): boolean {
  return !!email && email === deps.config.ownerEmail;
}

export function openingProblem(deps: Deps): string | null {
  if (deps.config.creem.mode === "test" && !deps.config.ownerTestRentals) {
    return "Payments are in test mode. Switch to live payments or enable owner-only testing on the server.";
  }
  const problem = creemSetupProblem(deps.config.creem);
  if (problem) return problem;
  if (deps.creem.keyRejected) return "Creem rejected the API key. Check the key and restart the account service.";
  if (!deps.providers.enabled()) return "No rental provider is configured.";
  return null;
}

export function initOwnerSettings(deps: Deps): void {
  deps.db.run("INSERT OR IGNORE INTO owner_settings (id, feedback_since) VALUES (1, ?)", deps.clock.now());
  // Fail closed after a configuration change, even if a previous deployment was open.
  deps.db.run("UPDATE owner_settings SET new_rentals = 'off' WHERE new_rentals <> ? AND new_rentals <> 'off'",
    openingProblem(deps) ? "off" : deps.config.creem.mode);
}

// A single run creates one pause per provider. Identify the run by its first open row.
export function failureRun(deps: Deps) {
  return deps.db.get<{ id: string; reason: string; started_at: number }>(
    `SELECT id, reason, started_at FROM provider_pauses WHERE kind = 'failures' AND ended_at IS NULL
     ORDER BY started_at, id LIMIT 1`);
}

export function setPaidSales(deps: Deps, enabled: boolean, seenRun: string | null): boolean {
  if (enabled && openingProblem(deps)) return false;
  return deps.db.transaction(() => {
    // An old Turn on or Reopen form must never dismiss a new failure run.
    if (enabled && (failureRun(deps)?.id ?? null) !== seenRun) return false;
    if (!deps.db.run("UPDATE owner_settings SET new_rentals = ? WHERE id = 1", enabled ? deps.config.creem.mode : "off")) return false;
    if (enabled && seenRun) {
      deps.db.run("UPDATE provider_pauses SET ended_at = ? WHERE kind = 'failures' AND ended_at IS NULL", deps.clock.now());
    }
    return true;
  });
}

/** All accounts, just the configured test owner, or nobody. */
export function paidAudience(deps: Deps): "all" | string | null {
  if (!deps.db.get("SELECT 1 FROM owner_settings WHERE id = 1 AND new_rentals = ?", deps.config.creem.mode)) return null;
  if (deps.config.creem.mode === "live") return "all";
  if (!deps.config.ownerTestRentals) return null;
  return deps.db.get<{ id: string }>("SELECT id FROM accounts WHERE email = ?", deps.config.ownerEmail)?.id ?? null;
}

export function paidSalesOpen(deps: Deps, accountId: string | null): boolean {
  const audience = paidAudience(deps);
  return audience === "all" || (audience !== null && audience === accountId);
}
