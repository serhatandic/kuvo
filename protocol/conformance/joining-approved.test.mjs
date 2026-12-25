// A computer joins with the key somebody approved. The test switch that hands out whole
// invitations is off here.
import assert from "node:assert/strict";
import fs from "node:fs";
import { createServer } from "node:http";
import path from "node:path";
import { test } from "node:test";
import { SetupCodes } from "../../relay/src/setup-code.ts";
import { until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const app = { "x-kuvo-from": "app" };
const listening = async (t, handle) => {
  const server = createServer(handle);
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => server.close(resolve)));
  return server.address().port;
};

async function approving(t, options) {
  const codes = new SetupCodes();
  const port = await listening(t, (request, response) => codes.handle(request, response, "127.0.0.1"));
  const { computer, leases, relay } = await bench(t, options);
  const add = (name, env = {}, how) => computer(name, undefined,
    () => ({ KUVO_TEST_INVITATIONS: "0", KUVO_TEST_SETUP_PORT: String(port), ...env }), how);
  const open = async box => box.connect(await box.start().ready());
  const post = (ask, route, body) => ask("POST", "kuvo/computers/add/" + route, body, app, 60000);
  const issue = async ask => {
    const reply = await post(ask, "code", { short: true });
    assert.equal(reply.status, 201, reply.text);
    return reply.json;
  };
  // Types a code of `ask`'s on `box` in the terminal and allows it there.
  const join = async (ask, box, { command = box.join, allow = pair => pair("approve") } = {}) => {
    const { code, ticket } = await issue(ask);
    let asked, decided;
    const outcome = await command(code, { afterStart: async child => {
      const pair = (action, request = asked?.request) => post(ask, "pairing", { ticket, action, request });
      asked = await until(async () => {
        const poll = await pair("poll");
        return poll.json?.state === "request" && poll.json;
      }, () => child.log());
      decided = await allow(pair);
    } });
    return { outcome, decided };
  };
  const setup = async ask => (await ask("GET", "kuvo/setup")).json;
  return { add, open, post, join, setup, leases, relay };
}

test("a computer with work of its own joins from the terminal with the key that was approved", { timeout: 120000 }, async t => {
  const { add, open, join, setup } = await approving(t);
  const [studio, used] = [await add("Studio"), await add("Independent", {}, { canonical: true })];
  const resident = used.start();
  const own = await setup(used.connect(await resident.ready()));
  await resident.stop();
  const work = path.join(used.home, "agents", "sessions", "ses_here", "session.json");
  write(work, '{"id":"ses_here"}\n', { mode: 0o600 });
  const main = await open(studio);
  const { outcome, decided } = await join(main, used);
  assert.equal(outcome.code, 0, outcome.log);
  assert.ok((await setup(main)).computers.some(row => row.key === decided.json.key), "the computer that joined is the one approved");
  assert.equal(decided.json.key, own.you.key, "it stays who it was");
  assert.equal(fs.readFileSync(work, "utf8"), '{"id":"ses_here"}\n');
});
