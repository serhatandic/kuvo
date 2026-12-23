// A computer's own OpenCode for the adding scenarios: the sign-ins stand-in installed where that
// computer's OpenCode is found (its account's `.opencode/bin`, first on its PATH), and its database.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { DatabaseSync } from "node:sqlite";
import { isolatedEnv, write } from "../adapter.mjs";

const program = fileURLToPath(new URL("./opencode-sign-ins-stand-in.mjs", import.meta.url));
const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";

export const runOpenCode = `exec ${quote(process.execPath)} ${quote(program)} "$@"`;

/** OpenCode installed in an OS account (its `.opencode/bin`): that folder, for a PATH. */
export function installOpenCode(account) {
  const bin = path.join(account, ".opencode", "bin");
  write(path.join(bin, "opencode"), `#!/bin/sh\n${runOpenCode}\n`, { mode: 0o755 });
  return bin;
}

/** A bench computer's `configure`: OpenCode installed in its account, and found only on its PATH. */
export function withOpenCode(folder) {
  const bin = installOpenCode(path.join(folder, "account"));
  return { PATH: [bin, isolatedEnv(folder).PATH].join(path.delimiter), KUVO_TEST_PATH_ONLY: "1" };
}

/** A bench computer's `configure` with no OpenCode anywhere on its PATH. */
export function withoutOpenCode(folder) {
  const empty = path.join(folder, "no-programs");
  fs.mkdirSync(empty, { recursive: true });
  return { PATH: empty, KUVO_TEST_PATH_ONLY: "1" };
}

/** Where the OpenCode of an OS account (its home folder) keeps its sign-ins. */
export const accountStore = account => path.join(account, ".local", "share", "opencode", "opencode.db");

/** Where that computer's OpenCode keeps its sign-ins. */
export const openCodeStore = home => accountStore(path.join(path.dirname(home), "account"));

/** Its sign-ins, as OpenCode keeps them: none where it hasn't kept any yet. */
export function openCodeSignIns(home) {
  return storedSignIns(openCodeStore(home));
}

/** The sign-ins kept in one OpenCode database (`accountStore`). */
export function storedSignIns(database) {
  if (!fs.existsSync(database)) return [];
  const db = new DatabaseSync(database, { readOnly: true });
  try {
    return db.prepare("SELECT integration_id, label, value, active FROM credential ORDER BY time_created, id").all()
      .map(row => ({ integrationID: row.integration_id, label: row.label, value: JSON.parse(row.value), active: row.active === 1 }));
  } finally { db.close(); }
}

/** A sign-in made in that OpenCode before (fake keys only). */
export function signedInBefore(home, signIn) {
  signedInBeforeAt(openCodeStore(home), signIn);
}

/** A sign-in made before in the OpenCode keeping that database (fake keys only). */
export function signedInBeforeAt(database, { integrationID, label, value }) {
  fs.mkdirSync(path.dirname(database), { recursive: true });
  const db = new DatabaseSync(database);
  try {
    db.exec(`CREATE TABLE IF NOT EXISTS credential (id text PRIMARY KEY, integration_id text, label text NOT NULL,
      value text NOT NULL, connector_id text, method_id text, active integer, time_created integer NOT NULL,
      time_updated integer NOT NULL);`);
    db.prepare("INSERT INTO credential VALUES ('crd_before', ?, ?, ?, NULL, NULL, 1, 0, 0)").run(integrationID, label, JSON.stringify(value));
  } finally { db.close(); }
}

/** New sign-ins are refused (`true`) or taken again. */
export function refuseSignIns(home, refuse) {
  const gate = openCodeStore(home) + ".refuse";
  if (refuse) write(gate, "");
  else fs.rmSync(gate, { force: true });
}
