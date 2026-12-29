// Two computers for the app's tests, as `protocol/conformance/two-computers.mjs` starts them, B a
// sandbox A rents that falls asleep: two real boxes, with stand-ins for the relay, the account
// service and the rental's broker (`rented-sandbox.mjs`).
//
// It prints the same first line and takes the same kind of commands: `agents.*` as there,
// `box.paired`, and `sandbox.sleep` (B's box stops, and A hears it's on standby), `sandbox.starts`
// (how often a start was asked for so far, each one of the few all customers share) and
// `sandbox.start` (what the provider does for a start: B's box runs again, in the same home).
// When its input ends it stops what it started and removes its folders.
import assert from "node:assert/strict";
import { createInterface } from "node:readline";
import { until } from "../../../../protocol/conformance/adapter.mjs";
import { bench, installBotWords } from "../../../../protocol/conformance/bench.mjs";
import { rentedSandbox } from "../../../../protocol/conformance/rented-sandbox.mjs";

const cleanups = [];
let ending;
const end = (code) => ending ??= (async () => {
  for (const cleanup of cleanups.reverse()) await Promise.resolve().then(cleanup).catch((error) => console.error(error));
  process.exit(code);
})();
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(signal, () => end(130));
process.stdout.on("error", () => end(1));
const commands = [];
let heard;
createInterface({ input: process.stdin })
  .on("line", (line) => {
    if (!line.trim()) return;
    try { commands.push(JSON.parse(line)); } catch { console.error(`Not a command: ${line}`); end(1); return; }
    heard?.();
  })
  .on("close", () => end(0));
// Bound startup through the rental join and the first connection to the guest.
const starting = setTimeout(() => { console.error("The computer and its sandbox didn't start within 3 minutes."); end(1); }, 180_000);

try {
  const t = { name: "a sleeping sandbox", after: (cleanup) => cleanups.push(cleanup) };
  const sandbox = await rentedSandbox(t);
  const { computer, leases, relay } = await bench(t, { agents: true, handover: true, presenceEvents: true });
  const shell = { SHELL: "/bin/bash", BASH_SILENCE_DEPRECATION_WARNING: "1" };
  const a = await computer("A", undefined, () => ({ ...shell, ...sandbox.mainEnv }));
  const b = await computer("B", undefined, () => ({ ...shell, ...sandbox.guestEnv }), { canonical: true });
  for (const each of [a, b]) installBotWords(each);
  const app = { "x-kuvo-from": "app" };
  const start = async (box) => {
    box.process = box.start();
    box.ask = box.connect(await box.process.ready());
    return (await box.ask("GET", "kuvo/setup")).json.you.key;
  };
  a.key = await start(a);
  await sandbox.rent(a.ask);
  const joined = await b.command(["install", "--rental-join"]);
  assert.equal(joined.code, 0, joined.log);
  sandbox.service.ready(sandbox.rental.key);
  const row = async () => (await a.ask("GET", "kuvo/computers", undefined, app)).json.computers.find((each) => each.key === b.key);
  const plan = async (asleep) => {
    sandbox.service.setSleeping(asleep);
    assert.equal((await a.ask("GET", "kuvo/account/subscriptions", undefined, app)).status, 200);
  };
  const wake = async () => {
    await plan(false);
    b.key = await start(b);
    await until(async () => (await row())?.reach === "connected", "The sandbox never connected.", 45000);
  };
  await wake();
  leases.acceptWakes = true;
  clearTimeout(starting);
  console.log(JSON.stringify({ relay: relay.url, A: { home: a.home, key: a.key }, B: { home: b.home, key: b.key } }));
  const takes = {
    // During A's update keep its first answers independent of the next plan read.
    "box.stop": async () => {
      sandbox.service.unavailable(true);
      await a.process.stop();
    },
    "box.start": async () => {
      assert.equal(await start(a), a.key);
      return (await row())?.sandbox?.botStatus ?? null;
    },
    "sandbox.sleep": async () => {
      await b.process.stop();
      await plan(true);
      await until(async () => (await row())?.sandbox?.standby, "The sandbox never reached standby.", 45000);
    },
    "sandbox.starts": () => leases.wakes,
    "sandbox.start": async () => {
      sandbox.service.unavailable(false);
      await wake();
    },
    "box.paired": async () => {
      let grant;
      await until(async () => {
        grant ??= (await a.ask("GET", "kuvo/phones")).json.phones.find((phone) => phone.name === "Kuvo test on A");
        return grant && (await b.ask("GET", "kuvo/phones")).json.phones.some((phone) => phone.key === grant.key && phone.pairing === grant.pairing);
      }, "The app's pairing never appeared on both computers.", 25000);
    },
  };
  for (;;) {
    if (!commands.length) await new Promise((resolve) => { heard = resolve; });
    const { id, on, call, args = [] } = commands.shift();
    try {
      const [object, method] = call.split(".");
      const { agents } = { A: a, B: b }[on];
      const take = takes[call] ?? (object === "agents" && typeof agents[method] === "function" ? agents[method].bind(agents) : undefined);
      assert.ok(take, `${on} takes no ${call}.`);
      const result = await take(...args);
      console.log(JSON.stringify({ id, ok: true, ...(result === undefined ? {} : { result }) }));
    } catch (error) {
      console.log(JSON.stringify({ id, error: String(error?.message ?? error) }));
    }
  }
} catch (error) {
  console.error(error);
  await end(1);
}
