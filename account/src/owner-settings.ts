import type { Deps } from "./deps.ts";

export function isOwner(deps: Deps, email: string | null): boolean {
  return !!email && email === deps.config.ownerEmail;
}

export function openingProblem(deps: Deps): string | null {
  if (deps.config.creem.mode === "test" && !deps.config.ownerTestRentals) {
    return "Payments are in test mode. Switch to live payments or enable owner-only testing on the server.";
  }
  if (!deps.providers.enabled()) return "No rental provider is configured.";
  return null;
}

export function initOwnerSettings(deps: Deps): void {
  deps.db.run("INSERT OR IGNORE INTO owner_settings (id, feedback_since) VALUES (1, ?)", deps.clock.now());
  // Fail closed after a configuration change, even if a previous deployment was open.
  deps.db.run("UPDATE owner_settings SET new_rentals = 'off' WHERE new_rentals <> ? AND new_rentals <> 'off'",
    openingProblem(deps) ? "off" : deps.config.creem.mode);
}

export function setNewRentals(deps: Deps, enabled: boolean): boolean {
  if (enabled && openingProblem(deps)) return false;
  return deps.db.run("UPDATE owner_settings SET new_rentals = ? WHERE id = 1", enabled ? deps.config.creem.mode : "off") === 1;
}

/** All accounts, just the configured test owner, or nobody. */
export function rentalAudience(deps: Deps): "all" | string | null {
  if (!deps.db.get("SELECT 1 FROM owner_settings WHERE id = 1 AND new_rentals = ?", deps.config.creem.mode)) return null;
  if (deps.config.creem.mode === "live") return "all";
  if (!deps.config.ownerTestRentals) return null;
  return deps.db.get<{ id: string }>("SELECT id FROM accounts WHERE email = ?", deps.config.ownerEmail)?.id ?? null;
}

export function newRentals(deps: Deps, accountId: string | null): boolean {
  const audience = rentalAudience(deps);
  return audience === "all" || (audience !== null && audience === accountId);
}
