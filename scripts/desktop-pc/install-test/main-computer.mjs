// A setup's main computer and its relay, for a server to join (the conformance bench's: a real box, an
// in-memory relay). Writes a setup code to <folder>/code (a new one once that's deleted), and keeps <folder>/computers with what its
// Computers lists: each one's name and how it's reached. Ends with its input.
//   KUVO_BOX_BIN=<kuvo-box> node main-computer.mjs <folder>
import fs from "node:fs";
import path from "node:path";
import { until } from "../../../protocol/conformance/adapter.mjs";
import { bench } from "../../../protocol/conformance/bench.mjs";

const folder = process.argv[2];
const cleanups = [];
const write = (name, text) => {
  fs.writeFileSync(path.join(folder, `${name}.new`), text, { mode: 0o644 });
  fs.renameSync(path.join(folder, `${name}.new`), path.join(folder, name));
};
let ending = false;
process.stdin.resume().on("end", async () => {
  ending = true;
  for (const cleanup of cleanups.reverse()) await Promise.resolve().then(cleanup).catch(console.error);
  process.exit(0);
});
const { computer, leases } = await bench({ after: (cleanup) => cleanups.push(cleanup) });
const main = await computer("main");
const ask = main.connect(await main.start().ready());
const setup = (await ask("GET", "kuvo/setup")).json;
const code = async () => {
  const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  if (invite.status !== 201) throw new Error(invite.text);
  // (It goes on the relay once there's a code to answer for.)
  await until(() => leases.leaseFor(setup.setup), "The main computer never claimed its setup on the relay.");
  write("code", `${invite.json.code}\n`);
};
await code();
while (!ending) {
  if (!fs.existsSync(path.join(folder, "code"))) await code();
  const listed = (await ask("GET", "kuvo/computers").catch(() => undefined))?.json?.computers ?? [];
  write("computers", listed.map((each) => `${each.name} ${each.here ? "here" : each.reach}\n`).join(""));
  await new Promise((resolve) => setTimeout(resolve, 500));
}
