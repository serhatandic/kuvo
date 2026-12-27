// Grok Build's first sign-in, which gets its runtime first: on a slow connection, one that stops,
// given up and asked again, and an agent that never gives its page; and a key given up. Real: the box. Stand-ins: the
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
    addKey: (key, attempt, account = CURSOR_PROVIDER) => request(cur.listener, "POST", `kuvo/sign-in/action?integration=${encodeURIComponent(account)}&agents=1`, { action: "addKey", key, attempt }, app, 40000),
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

test("a key given up is never saved: while its runtime loads, while it's looked up, and before it's an account", { timeout: 90000 }, async t => {
  const { cur, bun, cancel, addKey } = await signIn(t, { lasts: 1 });
  const saved = folder => { try { return JSON.parse(fs.readFileSync(path.join(folder, "auth.json"), "utf8")).apiKey; } catch { return undefined; } };
  const own = path.join(cur.home, "agents/cursor"), hold = path.join(cur.control, "hold-me");
  const asked = key => cur.heard().filter(each => each.op === "me" && each.apiKey === key).length;
  const givenUp = async (adding, attempt, account = CURSOR_PROVIDER) => {
    const at = Date.now();
    const cancelled = await request(cur.listener, "POST", `kuvo/sign-in/action?integration=${encodeURIComponent(account)}&agents=1`, { action: "cancel", attempt }, app, 30000);
    assert.equal(cancelled.status, 200, cancelled.text);
    assert.ok(Date.now() - at < 5000, "Cancel waited for it.");
    const ended = await adding;
    assert.ok(ended.status >= 400, `It was added all the same: ${ended.text}`);
  };

  // What it runs on is still loading.
  bun.stall = 0.3;
  let adding = addKey("key-loading", "key_1");
  await until(() => bun.asked.length > 0, "Its runtime was never asked for.");
  await givenUp(adding, "key_1");
  bun.stall = undefined;
  assert.equal(asked("key-loading"), 0);
  assert.equal(saved(own), undefined);

  // Whose key it is is being looked up.
  fs.writeFileSync(hold, JSON.stringify({ key: "key-looked-up", after: 0 }));
  adding = addKey("key-looked-up", "key_2");
  await until(() => asked("key-looked-up") > 0, () => "It was never looked up.\n" + cur.log(), 30000);
  await givenUp(adding, "key_2");
  fs.unlinkSync(hold);

  // The next is free to go at once, and is the one that's kept.
  const next = await addKey("key-kept", "key_3");
  assert.equal(next.status, 200, next.text);
  assert.equal(saved(own), "key-kept");
  // A cancel that overtook its key on the way counts too; one that comes late changes nothing.
  assert.equal((await cancel("key_4")).status, 404);
  assert.ok((await addKey("key-overtaken", "key_4")).status >= 400);
  assert.equal((await cancel("key_3")).status, 404);
  assert.equal(saved(own), "key-kept");

  // One for another account: looked up, checked, and looked up once more before it's an account.
  const call = (method, route, body) => request(cur.listener, method, `kuvo/agents/api/kuvo/accounts${route}`, body, app, 30000);
  const accounts = () => { try { return fs.readFileSync(path.join(cur.home, "agents/accounts.json"), "utf8"); } catch { return ""; } };
  const another = async () => {
    const made = await call("POST", "", { provider: CURSOR_PROVIDER });
    assert.equal(made.status, 200, made.text);
    const id = made.json.data.providerID;
    return { id };
  };
  const added = await another();
  fs.writeFileSync(hold, JSON.stringify({ key: "key-another", after: 2 }));
  adding = addKey("key-another", "key_5", added.id);
  await until(() => asked("key-another") > 2, () => "It was never looked up again.\n" + cur.log(), 30000);
  await givenUp(adding, "key_5", added.id);
  fs.unlinkSync(hold);
  const left = fs.readdirSync(cur.home, { recursive: true }).filter(file => path.basename(file) === "auth.json");
  assert.deepEqual(left, [path.join("agents/cursor", "auth.json")], "Its key is still in its folder.");
  assert.ok(!accounts().includes(added.id.split("@")[1]), "It became an account.");

  // An app that knows no cancel for a key takes the unfinished account away.
  fs.writeFileSync(hold, JSON.stringify({ key: "key-older-app", after: 1 }));
  adding = addKey("key-older-app", undefined, added.id);
  await until(() => asked("key-older-app") > 1, () => "It was never looked up.\n" + cur.log(), 30000);
  assert.equal((await call("DELETE", `/${encodeURIComponent(added.id)}?onlyUnsigned=1`)).status, 200);
  assert.ok((await adding).status >= 400);
  assert.ok(!accounts().includes(added.id.split("@")[1]), "It stayed.");
});
