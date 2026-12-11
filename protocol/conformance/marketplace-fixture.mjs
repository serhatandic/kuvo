// Test catalog, kept in a scratch home as a downloaded snapshot.
import path from "node:path";
import { readJSON, write } from "./adapter.mjs";

export const fixtureAgent = readJSON(new URL("../../box/test/fixtures/marketplace/agent.json", import.meta.url));
const bundled = readJSON(new URL("../../catalog/index.json", import.meta.url));
export const fixtureRevision = (bundled.revision ?? 0) + 1;
export function fixtureCatalog(revision = fixtureRevision, agents = [fixtureAgent]) {
  const catalog = { ...bundled, agents };
  if (revision === 0) delete catalog.revision;
  else catalog.revision = revision;
  return catalog;
}
export function seedCatalog(home, revision) {
  write(path.join(home, "box", "marketplace", "catalog-v1.json"), JSON.stringify(fixtureCatalog(revision)));
}
