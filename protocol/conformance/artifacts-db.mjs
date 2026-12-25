// The artifacts' database as the box keeps it (`artifacts/database.rs`), seeded before it starts.
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { write } from "./adapter.mjs";

const source = new URL("../../box/crates/kuvo_services/src/artifacts/database.rs", import.meta.url);
const schema = () => fs.readFileSync(source, "utf8").match(/db\.execute_batch\(\s*"([^"]+)"/)[1];

/** `entries` are `{a: header, v: version}`, and `copies` the bytes versions keep: `[hex hash, bytes]`. */
export function seedArtifacts(home, entries, copies = []) {
  const root = path.join(home, "artifacts");
  write(path.join(root, "key"), Buffer.alloc(32, 0x24));
  for (const [hex, bytes] of copies) write(path.join(root, "copies", hex.slice(0, 2), hex), bytes);
  const db = new DatabaseSync(path.join(root, "artifacts.db"));
  try {
    if (db.prepare("PRAGMA user_version").get().user_version === 0) db.exec(schema() + "PRAGMA user_version = 1;");
    db.exec("BEGIN");
    const artifact = db.prepare("INSERT OR REPLACE INTO artifact VALUES (?, ?, ?, ?)");
    const version = db.prepare("INSERT OR REPLACE INTO version VALUES (?, ?, ?, ?, ?)");
    const scope = db.prepare("INSERT OR IGNORE INTO scope VALUES (?, ?, ?)");
    for (const { a, v } of entries) {
      artifact.run(a.id, a.pinned ? 1 : 0, a.updated, JSON.stringify(a));
      version.run(a.id, v.n, v.kept ? v.hash : null, v.size, JSON.stringify(v));
      for (const session of a.where.sessions) scope.run("session", session, a.id);
      for (const bot of a.where.bots) scope.run("bot", bot, a.id);
    }
    db.exec("COMMIT");
  } finally { db.close(); }
}

/** Files an agent's tool made, as `[path, session]`, each a moment after the one before. */
export function seedMade(home, made) {
  seedArtifacts(home, made.map(([file, session], i) => {
    const id = "art_" + i.toString(16).padStart(24, "0"), at = new Date(Date.UTC(2026, 10, 1) + i).toISOString();
    return {
      a: { id, path: file, name: path.basename(file), kind: "code", type: "text/plain",
        where: { bots: [], sessions: [session], groups: [] }, pinned: null, gone: null, updated: at },
      v: { n: 1, at, by: { kind: "agent", session, agent: "claude" }, via: ["write"], edits: 1, status: "added", size: 12, hash: null, kept: false },
    };
  }));
}

/** Keeps the box from saving any artifact until it's let go: another program has the database. */
export function holdArtifacts(home) {
  const db = new DatabaseSync(path.join(home, "artifacts/artifacts.db"));
  db.exec("BEGIN IMMEDIATE");
  return { letGo() { db.exec("ROLLBACK"); db.close(); } };
}

/** A database from a Kuvo newer than any. Its bytes. */
export function seedNewerArtifacts(home) {
  seedArtifacts(home, []);
  const file = path.join(home, "artifacts/artifacts.db");
  const db = new DatabaseSync(file);
  db.exec("PRAGMA user_version = 99");
  db.close();
  return fs.readFileSync(file);
}
