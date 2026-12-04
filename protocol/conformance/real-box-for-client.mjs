// A native resident paired through the real device route, with a local relay.
// Its owner closes stdin to stop the resident and remove the scratch home.
import assert from "node:assert/strict";
import path from "node:path";
import { bench } from "./bench.mjs";
import { readJSON, relayAddress, until } from "./adapter.mjs";
const [device] = process.argv.slice(2);
const cleanups = [];
let ending;
const end = code => ending ??= (async () => {
  for (const cleanup of cleanups.reverse()) await cleanup();
  process.exit(code);
})();
for (const signal of ["SIGTERM", "SIGINT", "SIGHUP"]) process.on(signal, () => end(130));
process.stdin.on("end", () => end(0)).resume();
try {
  const { computer, relay, leases } = await bench({ after: cleanup => cleanups.push(cleanup) });
  const machine = await computer("real-box");
  const running = machine.start();
  const ask = machine.connect(await running.ready());
  const setup = (await ask("GET", "kuvo/setup")).json;
  // A solo native box does not reserve a relay lease until it needs one.
  // Start an enrollment through the same public route as the peer scenarios.
  const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "app" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "the fixture never obtained its relay lease");
  const paired = await ask("POST", "kuvo/devices/pair", { key: device, kind: "desktop", name: "Rust desktop" }, { "x-kuvo-from": "app" });
  assert.equal(paired.status, 200, paired.text);
  const link = readJSON(path.join(machine.home, "run/link.json"));
  const address = relayAddress(Buffer.from(link.secret, "base64url"));
  await until(() => relay.has(address), "the fixture never connected to its relay");
  console.log(JSON.stringify({ relay: relay.url, host: address.toString("base64url"), key: setup.you.key, token: paired.json.pairing }));
} catch (error) {
  console.error(error);
  await end(1);
}
