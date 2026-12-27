// A scenario may need the whole setup, including on a released computer. Use
// readJSON instead when checking exactly what the pre-start file contains.
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { isDeepStrictEqual } from "node:util";

export function readSetup(file) {
  const earlier = () => JSON.parse(fs.readFileSync(file, "utf8"));
  const location = path.join(path.dirname(file), "setup.db");
  if (!fs.existsSync(location)) return earlier();
  const db = new DatabaseSync(location, { readOnly: true, timeout: 10000 });
  try {
    db.exec("BEGIN");
    const version = db.prepare("PRAGMA user_version").get().user_version;
    if (!version ||
        !db.prepare("SELECT confirmed FROM state").get()?.confirmed) return earlier();
    const group = (table, key) => Object.fromEntries(db.prepare(`SELECT ${key} AS name,json FROM ${table} ORDER BY ${key}`).all()
      .map(row => [row.name, JSON.parse(row.json)]));
    const link = group("field", "name");
    for (const [field, table, key] of [["shared", "shared", "kind"], ["sharedOutcomes", "outcome", "operation"], ["leadership", "leader", "term"]]) {
      if (Object.hasOwn(link, field)) link[field] = group(table, key);
    }
    if (version >= 2) {
      const fields = group("choice", "id"), edits = group("edit", "id");
      const expand = ids => Object.fromEntries(ids.map(id => fields[id]));
      const separated = version >= 3 ? Object.keys(group("separated", "kind")) : [];
      if (!separated.length && Object.keys({ ...fields, ...edits }).length) separated.push("setupChoices");
      for (const kind of separated) {
        const entry = link.shared[kind], history = entry.offlineEdits;
        if (kind === "setupChoices") entry.value = expand(entry.value);
        if (history?.additions) history.additions = expand(history.additions);
        for (const list of ["versions", "choices", "receipts"]) {
          if (!history?.[list]) continue;
          history[list] = history[list].map(id => {
            const item = edits[id];
            return list === "versions" && item?.fields ? { ...item, fields: expand(item.fields) } : item;
          });
        }
      }
    }
    const replica = db.prepare("SELECT envelope,pieces FROM replica").get();
    if (replica) {
      link.setupReplica = JSON.parse(replica.envelope);
      const order = JSON.parse(replica.pieces);
      const piece = db.prepare("SELECT bytes FROM piece WHERE id=?");
      if (order.length) link.setupReplica.d = Buffer.concat(order.map(id => piece.get(id).bytes)).toString("base64url");
    }
    return link;
  } finally { db.close(); }
}

// Once a computer has started, its setup is in run/setup.db, and a complete run/link.json put beside
// it counts for nothing: a scenario that writes one would go on with the setup from before.
export function checkSeed(home) {
  const file = path.join(home, "run/link.json");
  let link, kept;
  // (A damaged one, or none, is the scenario's own.)
  try { link = JSON.parse(fs.readFileSync(file, "utf8")); kept = readSetup(file); } catch { return; }
  if (link.formatVersion === 2 || isDeepStrictEqual(link, kept)) return;
  throw new Error("This computer has started before, so it doesn't read what the scenario wrote in run/link.json. Use seedEarlierSetup.");
}

// Give a stopped fixture an earlier version's complete setup for its next start.
export function seedEarlierSetup(file, link) {
  if (link.formatVersion === 2) throw new Error("A small setup file can't seed a complete setup");
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify(link));
  for (const name of ["setup.db-wal", "setup.db-shm", "setup.db", "setup.head"]) {
    fs.rmSync(path.join(path.dirname(file), name), { force: true });
  }
}

// Leave a stopped computer's setup as an earlier version keeps it, for that version to start with.
export const leaveToEarlier = home => seedEarlierSetup(path.join(home, "run/link.json"), readSetup(path.join(home, "run/link.json")));
