// A named area still runs every case it did before it grew into separate files.
// Runners that already list the files can schedule them independently.
export function scenarioParts(area) {
  if (area === "adding") return ["adding", "adding-desktop"];
  if (area === "usage") return ["usage", "usage-accounts", "usage-insights", "usage-sharing"];
  if (area === "work-queue") return ["work-queue", "work-queue-recovery"];
  if (area === "updates") return ["updates", "updates-switch", "updates-trial", "updates-install"];
  if (area === "vault-list") return ["vault-list", "vault-list-imports", "vault-list-takeover", "vault-list-waits", "vault-list-back"];
  return [area];
}
