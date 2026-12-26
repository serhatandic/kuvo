// The backup command: a consistent copy of the database (VACUUM INTO, safe while the service
// runs), checked, encrypted with age to the public key in BACKUP_AGE_RECIPIENT, and written to
// BACKUP_DIR for a cron to ship off the machine. The plain copy only ever sits beside the
// database itself, and is deleted before this ends. Keeps the newest BACKUP_KEEP files (14).
//
//   DATA_DIR=… BACKUP_DIR=… BACKUP_AGE_RECIPIENT=age1… node --experimental-strip-types src/backup.ts
//
// Restore: `age -d -i <key file> <backup> > account.sqlite`, then put it in DATA_DIR (see README.md).

import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, renameSync, rmSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { databasePath } from "./db.ts";

const PREFIX = "kuvo-account-";
const SUFFIX = ".sqlite.age";

export interface BackupOptions {
  dataDir: string;
  backupDir: string;
  /** age recipients (age1… or ssh-ed25519 …), only public keys. */
  recipients: string[];
  keep: number;
  ageBin: string;
  now?: Date;
}

export function backup(options: BackupOptions): string {
  const source = databasePath(options.dataDir);
  if (!existsSync(source)) throw new Error(`no database at ${source}`);
  mkdirSync(options.backupDir, { recursive: true });
  const stamp = (options.now ?? new Date()).toISOString().replace(/[-:]/g, "").replace(/\.\d+Z$/, "Z");
  const plain = join(options.dataDir, `.backup-${stamp}.sqlite`);
  const target = join(options.backupDir, `${PREFIX}${stamp}${SUFFIX}`);
  const partial = `${target}.partial`;
  rmSync(plain, { force: true });
  try {
    const db = new DatabaseSync(source, { readOnly: true });
    try {
      db.prepare("VACUUM INTO ?").run(plain);
    } finally {
      db.close();
    }
    const copy = new DatabaseSync(plain);
    try {
      // Pending private mail lives only on the serving computer, never in a backup.
      // A restore must not re-send it. Older databases predate the outbox.
      if (copy.prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='feedback'").get()) {
        copy.exec("PRAGMA secure_delete=ON; DELETE FROM feedback; DELETE FROM feedback_receipts;");
      }
      // The same for the release email: a copy doesn't know who got it since, so it never goes on by itself
      // and the panel says so.
      if (copy.prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='release_run'").get()) {
        copy.exec(`UPDATE release_run SET paused = (until_at IS NOT NULL AND finished_at IS NULL),
          note = 'This database was restored from a backup. People who got the email after the backup would get it again.'`);
      }
      const check = copy.prepare("PRAGMA integrity_check").get() as { integrity_check: string };
      if (check.integrity_check !== "ok") throw new Error(`the copy failed its integrity check: ${check.integrity_check}`);
    } finally {
      copy.close();
    }
    const args = [...options.recipients.flatMap((r) => ["-r", r]), "-o", partial, plain];
    const age = spawnSync(options.ageBin, args, { encoding: "utf8" });
    if (age.error) throw new Error(`couldn't run ${options.ageBin}: ${age.error.message}`);
    if (age.status !== 0) throw new Error(`age failed: ${age.stderr.trim()}`);
    renameSync(partial, target);
  } finally {
    rmSync(plain, { force: true });
    rmSync(partial, { force: true });
  }
  const old = readdirSync(options.backupDir)
    .filter((f) => f.startsWith(PREFIX) && f.endsWith(SUFFIX))
    .sort()
    .slice(0, -options.keep);
  for (const file of old) rmSync(join(options.backupDir, file));
  return target;
}

function optionsFromEnv(env: NodeJS.ProcessEnv): BackupOptions {
  const recipients = (env.BACKUP_AGE_RECIPIENT ?? "").split(",").map((r) => r.trim()).filter(Boolean);
  if (recipients.length === 0) throw new Error("BACKUP_AGE_RECIPIENT is missing (an age public key, age1…)");
  for (const r of recipients) {
    if (!/^(age1[0-9a-z]+|ssh-(ed25519|rsa) \S+)$/.test(r)) throw new Error(`BACKUP_AGE_RECIPIENT isn't an age public key: ${r.slice(0, 12)}…`);
  }
  const keep = Number(env.BACKUP_KEEP ?? 14);
  if (!Number.isSafeInteger(keep) || keep < 1) throw new Error("BACKUP_KEEP must be a whole number of at least 1");
  return {
    dataDir: env.DATA_DIR || "./data",
    backupDir: env.BACKUP_DIR || "./backups",
    recipients,
    keep,
    ageBin: env.AGE_BIN || "age",
  };
}

if (import.meta.main) {
  try {
    console.log(backup(optionsFromEnv(process.env)));
  } catch (error) {
    console.error(`backup failed: ${error instanceof Error ? error.message : String(error)}`);
    process.exit(1);
  }
}
