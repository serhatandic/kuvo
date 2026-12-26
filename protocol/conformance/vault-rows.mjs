// The Vault's items and permissions as a computer has them (`box/vault/vault.db`): what a scenario
// finds there, or puts back there from outside. Never a password.
import { existsSync } from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

export const vaultFile = home => path.join(home, "box/vault/vault.db");
const kinds = { items: 1, grants: 2 }, tables = ["row", "part", "head"];

function open(home, use) {
  const db = new DatabaseSync(vaultFile(home), { timeout: 10000 });
  try { return use(db); } finally { db.close(); }
}

/** All `items` or `grants`, in their order. */
export const vaultRows = (home, kind) => !existsSync(vaultFile(home)) ? [] : open(home, db =>
  db.prepare("SELECT json FROM row WHERE kind = ? ORDER BY place").all(kinds[kind]).map(row => JSON.parse(row.json)));

/** Everything of a kind as it is now, and with that `putBack`, over whatever is there by then. */
export function copyRows(home, kind) {
  const kept = open(home, db => tables.map(table => db.prepare(`SELECT * FROM ${table} WHERE kind = ?`).all(kinds[kind])));
  return { putBack: () => open(home, db => {
    db.exec("BEGIN IMMEDIATE");
    tables.forEach((table, at) => {
      db.prepare(`DELETE FROM ${table} WHERE kind = ?`).run(kinds[kind]);
      for (const row of kept[at]) {
        db.prepare(`INSERT INTO ${table} (${Object.keys(row)}) VALUES (${Object.keys(row).map(() => "?")})`).run(...Object.values(row));
      }
    });
    db.exec("COMMIT");
  }) };
}

/** Changes who may use the items, from outside: from then on that counts for nothing. */
export const changeGrants = home => open(home, db => {
  const { changes } = db.prepare("UPDATE row SET json = replace(json, '\"bots\"', '\"everyone\"') WHERE kind = ?").run(kinds.grants);
  if (!changes) throw new Error("There are no permissions to change.");
});

/** Folds the log of a stopped computer's file into it, so the file alone is all there is. */
export const foldRows = home => open(home, db => db.exec("PRAGMA wal_checkpoint(TRUNCATE)"));
