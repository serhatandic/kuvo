// What the service's logic runs on. The server builds these from its settings; tests swap the
// clock, the mailer, Creem and the human check for ones they control.

import type { BoatWatch } from "./boat.ts";
import type { Clock } from "./clock.ts";
import type { Config } from "./config.ts";
import type { Creem } from "./creem.ts";
import type { Hasher } from "./crypto.ts";
import type { Db } from "./db.ts";
import type { HumanCheck } from "./human-check.ts";
import type { Mailer } from "./mail.ts";

export interface Deps {
  /** Storage. Each module keeps its own SQL next to the rules it enforces. */
  db: Db;
  clock: Clock;
  mailer: Mailer;
  config: Config;
  hasher: Hasher;
  boat: BoatWatch;
  creem: Creem;
  humanCheck: HumanCheck;
}
