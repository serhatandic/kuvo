// Two of your computers, joined as a real setup joins (bench.mjs: the relay and its lease stand-ins,
// an invitation code from the first, `install --join` on the second), for a client's own tests to
// meet: the desktop app's, in Rust (`gpui/kuvo_box/tests/two_computers/harness.rs`).
//
// It prints one line, `{relay, A: {home, key}, B: {home, key}}`, once each lists the other as
// connected. Then it takes one command a line, `{id, on, call, args}`, `call` being a method of that
// computer's scripted agent (`agents.script`, `agents.go`, `agents.seed`: acp.mjs `agentsOn`), and
// answers each with `{id, ok}` or `{id, error}`. When its input ends it stops what it started and
// removes its folders; killed instead, what it started goes with it all the same (adapter.mjs `tied`).
//
// KUVO_BOX_BIN: the box both run. KUVO_TEST_CHROME_BUILD (optional): a Chrome for Testing build, as
// a box keeps one (its `chromium-version` beside it), given to B as its browser, read only.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createInterface } from "node:readline";
import { until } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const cleanups = [];
let ending;
const end = (code) => ending ??= (async () => {
  for (const cleanup of cleanups.reverse()) await Promise.resolve().then(cleanup).catch((error) => console.error(error));
  process.exit(code);
})();

try {
  const { computer, leases, relay } = await bench({ after: (cleanup) => cleanups.push(cleanup) }, { agents: true });
  const chrome = process.env.KUVO_TEST_CHROME_BUILD;
  const a = await computer("A");
  const b = await computer("B", undefined, () => chrome ? { KUVO_BROWSER_IDLE: "60", KUVO_BROWSER_TAB_IDLE: "3600" } : {});
  if (chrome) {
    fs.mkdirSync(path.join(b.home, "browser"), { recursive: true });
    fs.symlinkSync(fs.realpathSync(chrome), path.join(b.home, "browser", "current"));
  }
  const ask = a.connect(await a.start().ready());
  const setup = (await ask("GET", "kuvo/setup")).json;
  const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "A never claimed its setup on the relay.");
  const joined = await b.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const theirs = b.connect(await b.start().ready());
  const key = { A: setup.you.key, B: (await theirs("GET", "kuvo/setup")).json.you.key };
  for (const [here, there] of [[ask, key.B], [theirs, key.A]]) {
    await until(async () => (await here("GET", "kuvo/computers")).json?.computers?.some((row) => row.key === there && row.reach === "connected"),
      "The two computers never listed each other as connected.", 30000);
  }
  const computers = { A: a, B: b };
  console.log(JSON.stringify({ relay: relay.url, A: { home: a.home, key: key.A }, B: { home: b.home, key: key.B } }));
  for await (const line of createInterface({ input: process.stdin })) {
    if (!line.trim()) continue;
    const { id, on, call, args = [] } = JSON.parse(line);
    try {
      const [object, method] = call.split(".");
      assert.equal(object, "agents", `Only the scripted agents take commands, not ${call}.`);
      const agents = computers[on]?.agents;
      assert.ok(agents && typeof agents[method] === "function", `${on} has no ${call}.`);
      await agents[method](...args);
      console.log(JSON.stringify({ id, ok: true }));
    } catch (error) {
      console.log(JSON.stringify({ id, error: String(error?.message ?? error) }));
    }
  }
  // (Its input ended: the test is done with them.)
  await end(0);
} catch (error) {
  console.error(error);
  await end(1);
}
