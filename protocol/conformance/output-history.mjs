import fs from "node:fs";
import path from "node:path";
import { createHash } from "node:crypto";
import { DatabaseSync } from "node:sqlite";
import { write } from "./adapter.mjs";

// Seed the old index as a beta.56 computer has it after months of incremental
// writes. There is no user content here; the largest history's length matches
// the Mini's aggregate journal counts. Beta.57's strict journal upgrade
// requires an authoritative replay even though this cached index is complete.
export function seedLongOutputHistory(home, { longest = 5905 } = {}) {
  const root = path.join(home, "artifacts");
  const memory = path.join(home, "bots/bot_fixture/MEMORY.md");
  const at = "2026-10-26T10:00:00.000Z";
  const remembered = "Fixture memory\n";
  write(memory, remembered);
  write(path.join(root, "key"), Buffer.alloc(32, 0x24));
  write(path.join(root, "tidied-v1.json"), "{}");
  const log = path.join(root, "log/0000-00.jsonl");
  write(log, "");
  const fd = fs.openSync(log, "a");
  const db = new DatabaseSync(path.join(root, "index-v1.sqlite"));
  let first, firstHeader, firstVersion, lines = 0;
  const updated = "2026-10-26T10:01:00.000Z";
  try {
    db.exec("CREATE TABLE state (stamp TEXT NOT NULL, lines INTEGER NOT NULL); CREATE TABLE artifact (id TEXT PRIMARY KEY, pinned INTEGER NOT NULL, updated TEXT NOT NULL, body TEXT NOT NULL); CREATE INDEX artifact_order ON artifact(pinned DESC, updated DESC, id DESC); CREATE TABLE scope (kind TEXT, name TEXT, id TEXT, PRIMARY KEY (kind, name, id)) WITHOUT ROWID; BEGIN");
    const save = db.prepare("INSERT INTO artifact VALUES (?, ?, ?, ?)");
    const scope = db.prepare("INSERT INTO scope VALUES (?, ?, ?)");
    const long = [longest, 1492, 796, 431, 319, 268, 265, 121, 98, 82, 83, 82];
    const repeated = [227, 217, 0, 7, 0, 0, 0, 0, 2, 3, 0, 0];
    for (let i = 0; i < 17657; i++) {
      const file = i === 0 ? memory : path.join(home, "workspace", "output-" + i + ".txt");
      const id = "art_" + createHash("sha256").update(file).digest("hex").slice(0, 24);
      if (i === 0) first = id;
      const a = { id, path: file, name: path.basename(file), kind: i === 0 ? "memory" : "document",
        type: i === 0 ? "text/markdown" : "text/plain",
        where: { bots: i === 0 ? ["bot_fixture"] : [], sessions: ["ses_fixture"], groups: [] },
        pinned: null, gone: null, updated: at };
      const versions = Array.from({ length: long[i] ?? (i < 3500 ? 2 : 1) }, (_, n) => ({
        n: n + 1, at, by: { kind: "agent", session: "ses_fixture", agent: "codex-cli" },
        turn: { session: "ses_fixture", message: "msg_" + n }, via: ["write"], status: n ? "modified" : "added",
        edits: 1, lines: { added: 1, removed: 0 }, kept: false,
        // (The memory's is the file's own: a record that differs is a change the folder watch adds a version for.)
        ...(i === 0 ? { size: remembered.length, hash: "sha256:" + createHash("sha256").update(remembered).digest("hex") }
          : { size: 100, hash: "sha256:" + "a".repeat(64) }),
        ...(i >= long.length && i % 5 === 0 ? { patch: "Synthetic output history line\n".repeat(200) } : {}),
      }));
      const initialHeader = i === 0 ? { ...a, where: { ...a.where, sessions: ["ses_older_scope"] } } : a;
      fs.writeSync(fd, versions.map((v, n) => JSON.stringify({ formatVersion: 1, a: n === 0 ? initialHeader : a, v })).join("\n") + "\n");
      lines += versions.length;
      for (let n = 0; n < (repeated[i] ?? 0); n++) {
        fs.writeSync(fd, JSON.stringify({ formatVersion: 1, a, v: versions[n] }) + "\n");
        lines++;
      }
      if (i === 0) {
        // A later interleaved entry replaces the first version, and a final
        // header-only entry must not remove the versions or old scope index.
        versions[0] = { ...versions[0], edits: 2 };
        firstVersion = versions[0];
        firstHeader = { ...a, updated, pinned: { by: "you", at: updated } };
        scope.run("bot", "bot_fixture", id);
        scope.run("session", "ses_older_scope", id);
      }
      const header = i === 0 ? firstHeader : a;
      save.run(id, i === 0 ? 1 : 0, header.updated, JSON.stringify({ ...header, versions }));
      scope.run("session", "ses_fixture", id);
    }
    fs.writeSync(fd, JSON.stringify({ formatVersion: 1, a: { ...firstHeader, pinned: null }, v: firstVersion }) + "\n");
    fs.writeSync(fd, JSON.stringify({ formatVersion: 1, a: firstHeader }) + "\n");
    lines += 2;
    const stamp = fs.statSync(log, { bigint: true });
    db.prepare("INSERT INTO state VALUES (?, ?)").run(JSON.stringify([["0000-00.jsonl", String(stamp.ino), String(stamp.size), String(stamp.mtimeNs)]]), lines);
    db.exec("COMMIT");
  } finally { fs.closeSync(fd); db.close(); }
  return { id: first, updated, longest };
}

