// The desktop's HTTP methods and followed topics must be present in the real
// Rust resident, not merely declared in the shared route specification.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, localRelay, openLine, privateHome, readJSON, request, scratch, startBox, until } from "./adapter.mjs";
import { standInEngine } from "./engine.mjs";
import { seed } from "./fixtures.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { offShape } from "./match.mjs";
import { appRoutes, appSourceAvailable, pattern } from "./app-route-inventory.mjs";

const binary = boxBinary();
const skip = !appSourceAvailable ? "The desktop source is not staged in this fixture" : undefined;

const macOnly = path => path === "kuvo/box/rehome";
async function checkRoutes(t, mac) {
  const root = fs.realpathSync(scratch());
  const home = path.join(root, "box");
  const env = { ...isolatedEnv(root), KUVO_TEST_ROUTE_INVENTORY: "1", KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_PRICE_FEEDS: "off" };
  const relay = await localRelay();
  const engine = await standInEngine(root, env);
  let box;
  t.after(async () => {
    await box?.stop();
    await Promise.all([engine.close(), relay.close()]);
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 3 });
  });
  privateHome(home);
  seed(home, root, mac, engine.record);
  // A setup with another member installs the transfer routes, which a
  // standalone computer need not offer.
  seedPeerSetup(home, relay.url);
  box = startBox({ binary, home, env, relay });
  const file = path.join(home, "run", "route-inventory.json");
  await box.ready();
  await until(() => fs.existsSync(file), () => `The debug resident did not publish its registered routes: ${box.log()}`);
  const registered = new Set(readJSON(file).map(([method, route]) => `${method} ${pattern(route)}`));
  // The terminal service owns the api/pty subtree and its WebSocket. The
  // terminals conformance area exercises these five exact method/path pairs.
  // Never consider an arbitrary API route served just because a fallback exists.
  const terminals = ["POST api/pty", "GET api/pty/:param", "PUT api/pty/:param", "DELETE api/pty/:param"];
  if (registered.has("API api/pty")) for (const route of terminals) registered.add(route);
  if (registered.has("SOCKET ")) registered.add("GET api/pty/:param/connect");
  // The old engine proxy is owned by row 4.7. When it is removed, its app
  // callers must be removed/replaced too; do not exempt new api/ requests.
  if (registered.has("ENGINE api")) for (const route of [
    "GET api/event", "GET api/integration", "GET api/session/:param",
    "GET api/session/:param/message", "GET api/session/active", "GET api/shell/:param/output",
    "POST api/session/:param/model", "POST api/integration/:param/connect/key",
    "POST api/integration/:param/connect/external", "POST api/integration/:param/connect/oauth/:param/complete",
    "DELETE api/integration/:param/connect/oauth/:param",
  ]) registered.add(route);
  const exceptions = readJSON(new URL("app-route-exceptions.json", import.meta.url));
  // Sign-in migration is only registered on a Mac resident.
  const applicable = appRoutes().filter(({ path }) => macOnly(path) === mac);
  if (mac) {
    assert.deepEqual(applicable.filter(({ method, path }) => !registered.has(`${method} ${pattern(path)}`)), [],
      "A Mac-only desktop caller has no resident method/path handler");
    return;
  }
  // Check coverage in both directions. A missed feed or command would otherwise
  // disappear from the list of callers checked against the resident below.
  const schema = readJSON(new URL("../vectors/routes/shapes/answers.json", import.meta.url));
  const groupChats = schema.routes.filter(r => r.feature === "group_chats").map(r => pattern(r.route));
  const groupChatCalls = applicable.filter(r => /^kuvo\/group_chats(?:\/|$)/.test(r.path)).map(r => `${r.method} ${pattern(r.path)}`);
  assert.deepEqual(groupChatCalls.sort(), groupChats.sort(), "The desktop must cover the Group Chats route contract");
  const missing = applicable.filter(({ method, path }) => !registered.has(`${method} ${pattern(path)}`));
  const unresolved = missing.filter(({ method, path }) => !Object.hasOwn(exceptions, `${method} ${pattern(path)}`));
  assert.deepEqual(unresolved, [], "A desktop caller has no resident method/path handler");
  assert.deepEqual(Object.keys(exceptions).sort(), missing.map(({ method, path }) => `${method} ${pattern(path)}`).sort(), "Remove resolved or obsolete exceptions");
  const directory = await request(await box.ready(), "GET", "kuvo/group_chats");
  assert.equal(directory.status, 200, directory.text);
  assert.equal(offShape("GET", "kuvo/group_chats", directory), null);
  // This first-run route was missed when only the shared route specs were checked.
  const answer = await request(await box.ready(), "GET", "kuvo/setup/ready");
  assert.equal(answer.status, 200, answer.text);
  assert.equal(offShape("GET", "kuvo/setup/ready", answer), null);
  for (const [tab, sections] of [
    ["overview", ["computer"]],
    ["projects", ["git", "worktrees"]],
    ["accounts", ["accounts", "usage"]],
    ["agents", ["models", "new-sessions", "conversations", "agents"]],
    ["permissions", ["permissions"]],
    ["browser", ["browser"]],
    ["vault", ["vault"]],
    ["storage", ["storage"]],
    ["advanced", ["advanced"]]
  ]) {
    const route = `kuvo/settings/tabs/${tab}`;
    const answer = await request(await box.ready(), "GET", route);
    assert.equal(answer.status, 200, answer.text);
    assert.deepEqual(answer.json.sections.map(section => section.id), sections);
    assert.equal(offShape("GET", route, answer), null);
    if (tab === "storage") {
      const rows = answer.json.sections[0].groups.flatMap(g => g.rows);
      const home = rows.find(r => r.id === "home-folder");
      const used = rows.find(r => r.id === "used");
      assert.ok(home && used, answer.text);
      if (typeof home.value !== "number") {
        assert.equal(home.value, "Measuring…");
        assert.equal(used.busy, "Measuring…");
        assert.equal(used.parts, undefined);
      }
    }
  }
  assert.ok(registered.has("GET kuvo/settings/tabs/:param/events"));
  const events = await openLine(await box.ready(), "", "kuvo/settings/tabs/projects/events");
  try {
    const frame = (await events.frames().next()).value;
    assert.deepEqual(frame.sections.map(section => section.id), ["git", "worktrees"]);
  } finally {
    events.close();
  }
  const info = await request(await box.ready(), "GET", "kuvo/info");
  assert.equal(info.status, 200, info.text);
  for (const feature of ["git.status", "names.titles", "sessions.mentions", "work.subagents", "settings.tabs", "group_chats"]) {
    assert.ok(info.json.features.includes(feature), `Missing gate feature ${feature}`);
  }
  assert.deepEqual(info.json.compatibility, { state: "open" });
}

test("every desktop route and followed topic has a resident handler", { skip, timeout: 60000 }, t => checkRoutes(t, false));
test("Mac-only desktop routes have a resident handler", { skip: skip ?? (process.platform !== "darwin" ? "Mac-only resident routes" : undefined), timeout: 60000 }, t => checkRoutes(t, true));
