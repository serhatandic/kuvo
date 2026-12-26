// A named area still runs every case it did before it grew into separate files.
// Runners that already list the files can schedule them independently.
export function scenarioParts(area) {
  if (area === "usage") return ["usage", "usage-accounts", "usage-insights"];
  if (area === "updates") return ["updates", "updates-switch", "updates-trial", "updates-install"];
  return [area];
}
