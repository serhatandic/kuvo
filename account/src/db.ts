// Storage: one SQLite file through Node's built-in node:sqlite, in WAL mode, migrated on open.
//
// node:sqlite is synchronous and the service runs on one thread, so a statement, or a transaction
// with no await inside it, runs whole before any other request's SQL: nothing interleaves with it.

import { mkdirSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { DatabaseSync, type SQLInputValue, type StatementSync } from "node:sqlite";
import { fileURLToPath } from "node:url";

export type Param = SQLInputValue;

const MIGRATIONS_DIR = join(dirname(fileURLToPath(import.meta.url)), "..", "migrations");

export class Db {
  readonly sqlite: DatabaseSync;
  private readonly statements = new Map<string, StatementSync>();
  private depth = 0;

  /** Opens (creating if needed) the database at `path`, or `:memory:`, and applies its migrations. */
  constructor(path: string) {
    if (path !== ":memory:") mkdirSync(dirname(path), { recursive: true });
    this.sqlite = new DatabaseSync(path);
    this.sqlite.exec("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;");
    migrate(this.sqlite);
  }

  private statement(sql: string): StatementSync {
    let statement = this.statements.get(sql);
    if (!statement) {
      statement = this.sqlite.prepare(sql);
      this.statements.set(sql, statement);
    }
    return statement;
  }

  /** The first row, or undefined. */
  get<T>(sql: string, ...params: Param[]): T | undefined {
    return this.statement(sql).get(...params) as T | undefined;
  }

  all<T>(sql: string, ...params: Param[]): T[] {
    return this.statement(sql).all(...params) as T[];
  }

  run(sql: string, ...params: Param[]): number {
    return Number(this.statement(sql).run(...params).changes);
  }

  /** `run`, on the disk before it returns, so a power cut can't take it back. Not inside a transaction. */
  runSynced(sql: string, ...params: Param[]): number {
    this.sqlite.exec("PRAGMA synchronous = FULL");
    try {
      return this.run(sql, ...params);
    } finally {
      this.sqlite.exec("PRAGMA synchronous = NORMAL");
    }
  }

  /** Runs `work` in one transaction (nested calls join the outer one). `work` must not be async. */
  transaction<T>(work: () => T): T {
    if (this.depth > 0) return work();
    this.sqlite.exec("BEGIN IMMEDIATE");
    this.depth++;
    try {
      const result = work();
      if (result instanceof Promise) throw new Error("a transaction's work must not be async");
      this.sqlite.exec("COMMIT");
      return result;
    } catch (error) {
      this.sqlite.exec("ROLLBACK");
      throw error;
    } finally {
      this.depth--;
    }
  }

  close(): void {
    this.statements.clear();
    this.sqlite.close();
  }
}

/** Applies `migrations/NNNN_*.sql` in order, each in its own transaction; user_version counts those applied. */
function migrate(sqlite: DatabaseSync): void {
  const files = readdirSync(MIGRATIONS_DIR).filter((f) => /^\d{4}_.*\.sql$/.test(f)).sort();
  const applied = Number((sqlite.prepare("PRAGMA user_version").get() as { user_version: number }).user_version);
  if (applied > files.length) throw new Error(`the database is at migration ${applied}, newer than this build (${files.length})`);
  // user_version counts files, without names. An unreleased order put
  // payments first. Both orders have all four changes at version 40.
  if (applied >= 37 && applied < 40 &&
      !sqlite.prepare(`SELECT 1 FROM pragma_table_info('waitlist') WHERE name='plan' AND "notnull"=0`).get()) {
    throw new Error(`database version ${applied} uses the unreleased migration order. Restore a schema 36 backup or recreate the test database.`);
  }
  for (const [index, file] of files.entries()) {
    if (index < applied) continue;
    sqlite.exec("BEGIN IMMEDIATE");
    try {
      sqlite.exec(readFileSync(join(MIGRATIONS_DIR, file), "utf8"));
      sqlite.exec(`PRAGMA user_version = ${index + 1}`);
      sqlite.exec("COMMIT");
    } catch (error) {
      sqlite.exec("ROLLBACK");
      throw new Error(`migration ${file} failed`, { cause: error });
    }
  }
}

/** The database file inside a data folder. */
export function databasePath(dataDir: string): string {
  return join(dataDir, "account.sqlite");
}
