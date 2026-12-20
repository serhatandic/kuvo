// A setup's main computer and its relay, for a server to join (the conformance bench's: a real box, an
// in-memory relay). Writes a setup code to <folder>/code (a new one once that's deleted), and keeps <folder>/computers with what its
// Computers lists: each one's name and how it's reached. Ends with its input.
//   KUVO_BOX_BIN=<kuvo-box> node main-computer.mjs <folder>
import fs from "node:fs";
import { createServer } from "node:http";
import { SetupCodes } from "../../../relay/src/setup-code.ts";
import assert from "node:assert/strict";
import os from "node:os";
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
const codes = new SetupCodes();
const server = createServer((req, res) => codes.handle(req, res, "127.0.0.1"));
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
cleanups.push(() => server.close());
const port = String(server.address().port);
write("setup-port", port);
const main = await computer("main", undefined, () => ({KUVO_TEST_SETUP_PORT: port, KUVO_TEST_INVITATIONS: "0"}));
const ask = main.connect(await main.start().ready());
const setup = (await ask("GET", "kuvo/setup")).json;
let ticket;
const pair = body => ask("POST", "kuvo/computers/add/pairing", {ticket, ...body}, {"x-kuvo-from":"app"});
const code = async () => {
  const invite = await ask("POST", "kuvo/computers/add/code", {short: true}, { "x-kuvo-from": "mac" });
  if (invite.status !== 201) throw new Error(invite.text);
  // (It goes on the relay once there's a code to answer for.)
  await until(() => leases.leaseFor(setup.setup), "The main computer never claimed its setup on the relay.");
  ticket = invite.json.ticket;
  assert.ok(ticket);
  write("code", `${invite.json.code}\n`);
};
await code();
while (!ending) {
  if (!fs.existsSync(path.join(folder, "code"))) await code();
  if (ticket) {
    const poll = await pair({action: "poll"});
    assert.equal(poll.status, 200, poll.text);
    if (poll.json.state === "request") {
      assert.equal(poll.json.name, os.hostname());
      assert.equal(poll.json.system, "Linux");
      assert.equal(poll.json.source, "127.0.0.1");
      const decision = await pair({action: "approve", request: poll.json.request});
      assert.equal(decision.json.state, "approved", decision.text);
      ticket = undefined;
    }
  }
  const listed = (await ask("GET", "kuvo/computers").catch(() => undefined))?.json?.computers ?? [];
  write("computers", listed.map((each) => `${each.name} ${each.here ? "here" : each.reach}\n`).join(""));
  await new Promise((resolve) => setTimeout(resolve, 500));
}
