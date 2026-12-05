// Kuvo Account's only entry point: reads the settings (see README.md and .env.example), opens the
// database, serves HTTP and runs the minute job.

import { createService } from "./app.ts";
import { BoatClient, noBoatWatch } from "./boat.ts";
import { MINUTE, systemClock } from "./clock.ts";
import { ConfigError, parseConfig } from "./config.ts";
import { CREEM_BASE_URLS, CreemClient } from "./creem.ts";
import { Hasher } from "./crypto.ts";
import { Db, databasePath } from "./db.ts";
import type { Deps } from "./deps.ts";
import { createHttpServer } from "./http.ts";
import { noHumanCheck, Turnstile } from "./human-check.ts";
import { mailerFor } from "./mail.ts";

let config;
try {
  config = parseConfig(process.env);
} catch (error) {
  if (!(error instanceof ConfigError)) throw error;
  console.error(`Kuvo Account can't start: ${error.message}`);
  process.exit(1);
}

const db = new Db(databasePath(config.dataDir));
const deps: Deps = {
  db,
  clock: systemClock,
  mailer: mailerFor(config),
  config,
  hasher: new Hasher(config.signinSecret),
  boat: config.boat ? new BoatClient(config.boat, () => 7 * 24 * 0.018 *
    (db.get<{ units: number }>("SELECT COALESCE(SUM(units),0) AS units FROM sandboxes WHERE state='live'")?.units ?? 0)) : noBoatWatch,
  creem: new CreemClient(CREEM_BASE_URLS[config.creem.mode], config.creem.apiKey),
  humanCheck: config.turnstileSecret ? new Turnstile(config.turnstileSecret) : noHumanCheck,
};
const service = createService(deps);
const server = createHttpServer(service, { trustProxy: config.trustProxy });
server.listen(config.port, config.host, () => {
  const rentals = config.boat ? `rentals on (${config.boat.live ? "boat" : "loopback stand-in"})` : "rentals off";
  console.log(`Kuvo Account on ${config.host}:${config.port}: Creem ${config.creem.mode}, mail by ${config.mailer}, ${rentals}`);
  // One line, without values: a stray or half-set BOAT_* turns rentals off, never the service.
  if (config.boatProblem) console.error(config.boatProblem);
});

// The minute job; a round that runs long is never overlapped by the next.
let running = false;
const minute = setInterval(async () => {
  if (running) return;
  running = true;
  try {
    await service.everyMinute();
  } catch (error) {
    console.error("the minute job failed", error);
  } finally {
    running = false;
  }
}, MINUTE);

let waking = false;
const wakePoll = setInterval(async () => {
  if (waking) return;
  waking = true;
  try { await service.pendingRentalWakes(); }
  catch { console.error("pending rental wake check failed"); }
  finally { waking = false; }
}, 5_000);

for (const signal of ["SIGTERM", "SIGINT"] as const) {
  process.on(signal, () => {
    clearInterval(minute);
    clearInterval(wakePoll);
    server.close(() => {
      db.close();
      process.exit(0);
    });
    server.closeIdleConnections();
    setTimeout(() => process.exit(0), 10_000).unref();
  });
}
