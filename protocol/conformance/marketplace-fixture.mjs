// Test catalog, signed with a made-up key and kept in a scratch home as a downloaded snapshot.
import crypto from "node:crypto";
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

const keyOf = seed => crypto.createPrivateKey({ format: "der", type: "pkcs8",
  key: Buffer.concat([Buffer.from("302e020100300506032b657004220420", "hex"), Buffer.alloc(32, seed)]) });
/** A list as the service serves it. The boxes here take the one signed by `seed` 7 (adapter.mjs). */
export function signedCatalog(catalog, seed = 7) {
  const list = Buffer.from(typeof catalog === "string" ? catalog : JSON.stringify(catalog)), key = keyOf(seed);
  return JSON.stringify({
    list: list.toString("base64"),
    signature: crypto.sign(null, Buffer.concat([Buffer.from("kuvo-marketplace v1\n"), list]), key).toString("base64"),
    key: crypto.createPublicKey(key).export({ format: "jwk" }).x,
  });
}
export const keptCatalog = home => path.join(home, "box", "marketplace", "catalog-signed-v1.json");
export function seedCatalog(home, revision) {
  write(keptCatalog(home), signedCatalog(fixtureCatalog(revision)));
}
