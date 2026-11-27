// What the service's logic runs on. The Worker builds these from its bindings; tests swap the clock and the mailer.

import type { BoatWatch } from "./boat.ts";
import type { Clock } from "./clock.ts";
import type { Config } from "./config.ts";
import type { Hasher } from "./crypto.ts";
import type { Mailer } from "./mail.ts";

export interface Deps {
  /** Storage: the D1 database. Each module keeps its own SQL next to the rules it enforces. */
  db: D1Database;
  clock: Clock;
  mailer: Mailer;
  config: Config;
  hasher: Hasher;
  boat: BoatWatch;
}
