// A service runs one store at a time. Scope reads here, before job limits,
// customer lookups or a call to Creem. The underlying rows survive a return
// to the other store. Neither a provider id nor the current catalogue carries
// that history. The original checkout owns it, even after a plan change.
import { creemProductConfigured, creemWebhookConfigured } from "./config.ts";
import { sha256Hex } from "./crypto.ts";
import type { Deps } from "./deps.ts";

export function initPaymentStore({ db, config: { creem } }: Deps): void {
  const mode = creem.mode;
  if (mode !== "test" && mode !== "live") throw new Error("Unknown Creem mode");
  // Even with sales closed a subscriber can change products. Check each
  // setting independently. An unset value mustn't forget a previous one.
  type Store = { products: string; webhook_hash: string | null };
  const previous = db.get<Store>("SELECT products, webhook_hash FROM creem_stores WHERE mode=?", mode);
  const other = db.get<Store>("SELECT products, webhook_hash FROM creem_stores WHERE mode<>?", mode);
  const products: Record<string, string> = previous ? JSON.parse(previous.products) : {};
  for (const [key, id] of creem.products) if (creemProductConfigured(id)) products[key] = id;
  const ids = Object.values(products);
  const hash = creemWebhookConfigured(creem.webhookSecret) ? sha256Hex(creem.webhookSecret) : previous?.webhook_hash ?? null;
  const otherIds: string[] = other ? Object.values(JSON.parse(other.products)) : [];
  // An older subscription can still have an ID from before the last catalogue.
  const billedElsewhere = db.get(
    `SELECT 1 FROM subscriptions b JOIN checkouts c ON c.request_id=b.request_id
     WHERE c.creem_mode<>? AND b.product_id IN (SELECT value FROM json_each(?))`, mode, JSON.stringify(ids));
  if ((hash && other?.webhook_hash === hash) || ids.some(id => otherIds.includes(id)) || billedElsewhere) {
    throw new Error("Creem settings overlap the other payment store. Check the webhook secret and product IDs.");
  }
  db.run(`INSERT INTO creem_stores(mode,products,webhook_hash) VALUES (?,?,?)
    ON CONFLICT(mode) DO UPDATE SET products=excluded.products, webhook_hash=excluded.webhook_hash
    WHERE products<>excluded.products OR webhook_hash IS NOT excluded.webhook_hash`, mode, JSON.stringify(products), hash);

  // Connection-local, including when tests restart on the same connection.
  // A new hold counts from the instant it's made, before it has a checkout.
  db.sqlite.exec(`
    DROP VIEW IF EXISTS temp.current_holds;
    DROP VIEW IF EXISTS temp.current_subscriptions;
    DROP VIEW IF EXISTS temp.store_subscriptions;
    DROP VIEW IF EXISTS temp.store_checkouts;
    CREATE TEMP VIEW store_checkouts AS SELECT c.rowid AS rowid,c.* FROM checkouts c
      WHERE c.creem_mode='${mode}' AND c.grant_id IS NULL;
    CREATE TEMP VIEW store_subscriptions AS SELECT s.rowid AS rowid,s.* FROM subscriptions s
      JOIN store_checkouts c ON c.request_id=s.request_id WHERE s.grant_id IS NULL;
    CREATE TEMP VIEW current_subscriptions AS SELECT s.* FROM subscriptions s
      JOIN checkouts c ON c.request_id=s.request_id WHERE s.grant_id IS NOT NULL OR c.creem_mode='${mode}';
    CREATE TEMP VIEW current_holds AS SELECT h.* FROM holds h WHERE h.grant_id IS NOT NULL OR NOT EXISTS
      (SELECT 1 FROM checkouts c WHERE c.request_id=h.id AND c.creem_mode IS NOT '${mode}');
  `);
}

export function customerColumn(deps: Deps) {
  return deps.config.creem.mode === "test" ? "creem_test_customer_id" : "creem_live_customer_id";
}
