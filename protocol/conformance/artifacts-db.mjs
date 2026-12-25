// The artifacts' database as the box keeps it (`artifacts/database.rs`), seeded before it starts.
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { write } from "./adapter.mjs";

/** `entries` are `{a: header, v: version}`, and `copies` the bytes versions keep: `[hex hash, bytes]`. */
export function seedArtifacts(home, entries, copies = []) {
  const root = path.join(home, "artifacts");
  write(path.join(root, "key"), Buffer.alloc(32, 0x24));
  for (const [hex, bytes] of copies) write(path.join(root, "copies", hex.slice(0, 2), hex), bytes);
  const db = new DatabaseSync(path.join(root, "artifacts.db"));
  try {
    db.exec(`BEGIN;
      CREATE TABLE artifact (id TEXT PRIMARY KEY, pinned INTEGER NOT NULL, updated TEXT NOT NULL, json TEXT NOT NULL);
      CREATE INDEX artifact_order ON artifact (pinned DESC, updated DESC, id DESC);
      CREATE TABLE version (id TEXT NOT NULL, n INTEGER NOT NULL, copy TEXT, size INTEGER NOT NULL, json TEXT NOT NULL, PRIMARY KEY (id, n));
      CREATE INDEX version_copy ON version (copy, size) WHERE copy IS NOT NULL;
      CREATE TABLE scope (kind TEXT NOT NULL, name TEXT NOT NULL, id TEXT NOT NULL, PRIMARY KEY (kind, name, id)) WITHOUT ROWID;
      PRAGMA user_version = 1`);
    const artifact = db.prepare("INSERT OR REPLACE INTO artifact VALUES (?, ?, ?, ?)");
    const version = db.prepare("INSERT INTO version VALUES (?, ?, ?, ?, ?)");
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
