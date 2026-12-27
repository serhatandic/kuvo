// Grok Build's first sign-in, which gets its runtime first: on a slow connection, one that stops,
// given up and asked again, and an agent that never gives its page. Real: the box. Stand-ins: the
// server its runtime comes from, and the SDK.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { request, scratch, until } from "./adapter.mjs";
import { headers } from "./claude.mjs";
import { CURSOR_PROVIDER, scriptedCursor, slowBun } from "./cursor.mjs";

const PAGE = "https://cursor.example.test/login?kuvo=1";
const app = { ...headers, "x-kuvo-from": "app" };

async function signIn(t, options, extraEnv = {}) {
  const folder = scratch();
  t.after(() => fs.rmSync(folder, { recursive: true, force: true }));
  const bun = await slowBun(folder, options);
  t.after(() => bun.close());
  const cur = await scriptedCursor({ signedIn: false, extraEnv: { ...bun.env, ...extraEnv } });
  t.after(() => cur.close());
  await cur.start();
  const ask = (method, route, body) => request(cur.listener, method, `kuvo/sign-in/${route}integration=${CURSOR_PROVIDER}&agents=1`, body, app, 30000);
  return {
    cur, bun,
    start: async () => {
      const at = Date.now(), started = await ask("POST", "start?", { methodID: "browser" });
      assert.equal(started.status, 200, started.text);
      return { ...started.json, took: Date.now() - at };
    },
    status: attempt => ask("GET", `status?attempt=${attempt}&`),
    cancel: attempt => ask("POST", "action?", { action: "cancel", attempt }),
  };
}

test("Grok Build's sign-in is there while its runtime loads, goes on from what was loaded, and opens its page", { timeout: 90000 }, async t => {
  const { cur, bun, start, status, cancel } = await signIn(t, { lasts: 6 });
  bun.cut = 0.5;
  const first = await start();
  assert.ok(first.took < 3000, `Answered after ${first.took} ms.`);
  assert.equal(first.url, "");
  const going = (await status(first.attemptID)).json;
  assert.deepEqual([going.status, going.url, going.message, going.instructions],
    ["pending", "", "Downloading what Grok Build needs…", "The sign-in page opens in your browser when it’s ready."]);
  // Its connection broke halfway: asked for again from there.
  await until(() => bun.asked.length >= 2, "It never went on.", 20000);
  assert.ok(bun.asked[1] >= bun.size / 2, `It went on from ${bun.asked[1]} of ${bun.size}.`);
  // Given up while it loads, and asked for again at once.
  assert.equal((await cancel(first.attemptID)).status, 200);
  assert.equal((await status(first.attemptID)).status, 404);
  bun.cut = undefined;
  bun.lasts = 0;
  const next = await start();
  await until(async () => (await status(next.attemptID)).json?.url === PAGE, () => "Its page never came.\n" + cur.log(), 30000);
  assert.ok(bun.asked.at(-1) >= bun.size / 2, "Started from nothing again.");
  assert.ok(!fs.readdirSync(path.join(cur.home, "run/agents/programs/bun")).some(name => name.startsWith(".bun-download-")), "What was loaded is cleared once it's unpacked.");
  // Another start takes over from one whose window is gone.
  const last = await start();
  assert.equal(last.url, PAGE);
  assert.equal((await status(next.attemptID)).status, 404);
  cur.go("login-complete");
  await until(async () => (await status(last.attemptID)).json?.status === "complete", () => "It never finished.\n" + cur.log(), 20000);
});

test("Grok Build's sign-in says why when its download stops for good, and Try Again goes on", { timeout: 90000 }, async t => {
  const { cur, bun, start, status } = await signIn(t, { lasts: 1 }, { KUVO_TEST_NO_BYTES_MS: "1500" });
  bun.stall = 0.5;
  const first = await start();
  let ended;
  await until(async () => (ended = (await status(first.attemptID)).json)?.status === "failed", "It never ended.", 20000);
  assert.deepEqual([ended.reason, ended.failure], ["stalled", "The download of what Grok Build needs stopped moving. Check the connection, then try again."]);
  bun.stall = undefined;
  const next = await start();
  await until(async () => (await status(next.attemptID)).json?.url === PAGE, () => "Its page never came.\n" + cur.log(), 30000);
  assert.ok(bun.asked.at(-1) >= bun.size / 2);
});

test("Grok Build that never gives its page doesn't hold the account", { timeout: 60000 }, async t => {
  const { cur, start, status, cancel } = await signIn(t, {});
  cur.go("no-page");
  const first = await start();
  assert.equal(first.url, "");
  await until(async () => (await status(first.attemptID)).json?.message === "Waiting for Grok Build’s page…", "It never said what it waits for.", 20000);
  assert.equal((await cancel(first.attemptID)).status, 200);
  fs.unlinkSync(path.join(cur.control, "no-page"));
  const next = await start();
  await until(async () => (await status(next.attemptID)).json?.url === PAGE, () => "Its page never came.\n" + cur.log(), 20000);
});
