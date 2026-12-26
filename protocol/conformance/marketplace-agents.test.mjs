// Add Agent in the Marketplace (`kuvo/marketplace/agents/<id>/options` and `…/add`): what adding
// one offers here (the models that run here, its routines, each off), and the bot it makes, once
// for a request: its name and job from the catalog, its model, its scope and its routines.
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import test from "node:test";
import { request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { offShape } from "./match.mjs";
import { fixtureAgent, fixtureCatalog, fixtureRevision, keptCatalog, seedCatalog, signedCatalog } from "./marketplace-fixture.mjs";
import { wakesOf } from "./wakes.mjs";
import { settingsOf } from "./settings-store.mjs";

const words = new URL("../../box/resources/shared/bot-words.json", import.meta.url);

// The released built-in snapshot takes precedence over an older cached download, but a
// newer download supplies both screens. No network or live catalog is needed.
test("New Bot and Marketplace both use the newest catalog, with no bundled agents", { timeout: 90000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Lab");
  for (const revision of [undefined, 0, fixtureRevision]) {
    if (revision !== undefined) seedCatalog(lab.home, revision);
    write(path.join(lab.home, "bin", "bot-words.json"), fs.readFileSync(words));
    const box = lab.start();
    const ready = await box.ready();
    const ask = (route) => request(ready, "GET", route, undefined, { "x-kuvo-from": "app" });
    const templates = await ask("kuvo/bots/templates");
    assert.equal(templates.status, 200, templates.text);
    const browse = await ask("kuvo/marketplace");
    assert.equal(browse.status, 200, browse.text);
    const area = browse.json.areas.find(each => each.id === "agents");
    const expected = revision === fixtureRevision ? [fixtureAgent.id] : [];
    assert.deepEqual(templates.json.templates.map(each => each.id), expected);
    assert.deepEqual(area.items.map(each => each.id), expected);
    assert.equal(area.title, "Bots");
    assert.equal(area.count, expected.length);
    if (!expected.length) assert.equal(area.empty, "No ready-made bots yet.");
    if (revision === fixtureRevision) {
      assert.deepEqual(area.items[0].look, fixtureAgent.look);
      assert.deepEqual(templates.json.templates, [{
        id: fixtureAgent.id, name: fixtureAgent.title, job: fixtureAgent.summary,
        instructions: fixtureAgent.instructions, look: fixtureAgent.look,
        personality: fixtureAgent.personality, wantsProject: fixtureAgent.wantsProject,
        digest: area.items[0].digest,
      }]);
      assert.match(area.items[0].digest, /^[0-9a-f]{64}$/);
      assert.equal(offShape("GET", "kuvo/bots/templates", templates), null);
      const filtered = await ask(`kuvo/marketplace?category=${encodeURIComponent(fixtureAgent.category)}`);
      assert.equal(filtered.status, 200, filtered.text);
      assert.equal(filtered.json.areas.find(each => each.id === "agents").filteredLine, `1 bot in ${fixtureAgent.category}`);
      const searched = await ask("kuvo/marketplace?q=not-a-matching-bot");
      assert.equal(searched.status, 200, searched.text);
      assert.equal(searched.json.areas.find(each => each.id === "agents").empty, "No bots match your search.");
    }
    await box.stop();
  }
});

// The only external service here is a loopback catalog. Hold the second response until the
// page has answered, so the test also catches waiting for the network on Marketplace open.
async function catalogServer(t, serve) {
  const server = http.createServer(serve);
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => {
    server.close(resolve);
    server.closeAllConnections();
  }));
  return { KUVO_TEST_MARKETPLACE_CATALOG: `http://127.0.0.1:${server.address().port}/v1/marketplace/signed` };
}

test("Startup and opening Marketplace fetch privately, keeping the latest usable catalog offline", { timeout: 90000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const { look, personality, wantsProject, ...bare } = fixtureAgent;
  const calls = [];
  const tag = 'W/"first"';
  let serve = res => res.writeHead(200, { ETag: tag }).end(signedCatalog(fixtureCatalog(fixtureRevision, [bare])));
  const env = await catalogServer(t, (req, res) => {
    calls.push([req.method, req.url, req.headers]);
    serve(res);
  });
  const lab = await computer("Lab", undefined, () => env);
  write(path.join(lab.home, "bin", "bot-words.json"), fs.readFileSync(words));
  const box = lab.start();
  let ready = await box.ready();
  const ask = async (method, route) => {
    const answer = await request(ready, method, route, undefined, { "x-kuvo-from": "app" });
    assert.equal(answer.status, 200, answer.text);
    assert.equal(offShape(method, route, answer), null);
    return answer.json;
  };
  const templates = async () => (await ask("GET", "kuvo/bots/templates")).templates.map(({ digest, ...shown }) => {
    assert.match(digest, /^[0-9a-f]{64}$/);
    return shown;
  });
  const browse = () => ask("GET", "kuvo/marketplace");
  const ids = page => page.areas.find(area => area.id === "agents").items.map(row => row.id);
  const refresh = () => ask("POST", "kuvo/marketplace/refresh");
  const cache = keptCatalog(lab.home);
  await until(() => fs.existsSync(cache), "The resident did not fetch the catalog on its own.");
  const template = { id: bare.id, name: bare.title, job: bare.summary, instructions: bare.instructions };
  assert.deepEqual(await templates(), [template]);

  let held;
  serve = res => { held = res; };
  const first = await browse();
  assert.deepEqual(ids(first), [bare.id]);
  assert.equal(Object.hasOwn(first.areas.find(area => area.id === "agents").items[0], "look"), false);
  assert.ok(first.readAgainIn > 0);
  await until(() => held, "Opening Marketplace did not check the catalog.");
  assert.equal(calls.length, 2);
  assert.equal(calls[0][2]["if-none-match"], undefined);
  assert.equal(calls[1][2]["if-none-match"], tag);
  for (const [method, url, headers] of calls) {
    assert.equal(method, "GET");
    assert.equal(url, "/v1/marketplace/signed");
    assert.deepEqual(Object.keys(headers).filter(key => !["host", "accept", "accept-encoding", "if-none-match", "connection"].includes(key)), []);
  }

  const next = fixtureCatalog(fixtureRevision + 1, [bare, { ...bare, id: "depends", apps: ["future"] }]);
  // Future entries can have their own shapes. Hiding their dependent bots must
  // leave unrelated skills, integrations and templates usable.
  next.skills.push({ id: "workshop", package: { kind: "new" } });
  next.agents.push({ ...bare, id: "workshop-bot", skills: ["workshop"] }, { id: "new-format", task: {} });
  next.apps = [
    { ...next.apps[0], id: "future", auth: "passkey" },
    { ...next.apps[0], id: "garden", title: "Garden", url: "https://garden.invalid/mcp" },
    // One entry with a mistake, or listed twice, is left out by itself.
    { auth: "token" },
    { ...next.apps[0], id: "garden", title: "Garden again", url: "https://garden.invalid/mcp" },
  ];
  next.skills.push({ ...next.skills[0], id: "no-files", files: [] });
  held.writeHead(200, { ETag: '"next"' }).end(signedCatalog(next));
  const fresh = await until(async () => {
    const page = await browse();
    return !page.readAgainIn && page;
  }, "The catalog check did not finish.");
  assert.deepEqual(fresh.areas.find(area => area.id === "apps").items.map(row => row.id), ["garden"]);
  assert.deepEqual(ids(fresh), [bare.id]);
  assert.deepEqual(await templates(), [template]);
  assert.equal(calls.length, 2, "reading the result must not start another check");
  const good = fs.readFileSync(cache, "utf8");
  assert.deepEqual(JSON.parse(Buffer.from(JSON.parse(good).list, "base64")), next);
  serve = res => res.writeHead(304).end();
  assert.deepEqual(await refresh(), { refreshed: false });
  const newer = next.revision + 1;
  for (const [status, body] of [
    [404, "missing"], [200, ""], [200, "{"], [200, { ...next, revision: newer, format: 2 }],
    [200, { ...next, revision: newer, skills: null }],
    [200, { format: 1, revision: newer, apps: [{ auth: "token" }], agents: [], skills: [{ ...next.skills[0], files: [] }] }],
    [200, { format: 1, revision: newer, apps: [next.apps[0]], agents: [], skills: [] }],
    [200, { format: 1, revision: newer, apps: [], skills: [], agents: [] }],
    [200, fixtureCatalog(0, [])], [200, fixtureCatalog(fixtureRevision, [])], [200, fixtureCatalog(next.revision, [])],
  ]) {
    serve = res => res.writeHead(status, { ETag: '"bad"' }).end(typeof body === "string" ? body : signedCatalog(body));
    assert.equal((await refresh()).refreshed, false);
    assert.equal(calls.at(-1)[2]["if-none-match"], '"next"');
    assert.ok(fs.readFileSync(cache, "utf8") === good);
  }
  await box.stop();
  serve = res => res.destroy();
  ready = await lab.start().ready();
  assert.equal((await refresh()).refreshed, false);
  assert.deepEqual(await templates(), [template]);
  const offline = await until(async () => {
    const page = await browse();
    return !page.readAgainIn && page;
  }, "The offline page did not finish checking.");
  assert.deepEqual(ids(offline), [bare.id]);
  assert.deepEqual(offline.areas.find(area => area.id === "apps").items.map(row => row.id), ["garden"]);
  serve = res => res.end(signedCatalog(fixtureCatalog(newer, [])));
  assert.equal((await refresh()).refreshed, true);
  assert.deepEqual(await templates(), []);
  assert.deepEqual(ids(await browse()), []);
});

test("Bots are loading while the catalog is checked, then empty, unread or listed as the check came out", { timeout: 90000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  let held;
  let serve = res => { held = res; };
  const env = await catalogServer(t, (_req, res) => serve(res));
  const lab = await computer("Lab", undefined, () => env);
  write(path.join(lab.home, "bin", "bot-words.json"), fs.readFileSync(words));
  const ready = await lab.start().ready();
  const ask = async (method, route) => {
    const answer = await request(ready, method, route, undefined, { "x-kuvo-from": "app" });
    assert.equal(answer.status, 200, answer.text);
    assert.equal(offShape(method, "kuvo/marketplace", answer), null);
    return answer.json;
  };
  const area = (page, id) => page.areas.find(each => each.id === id);
  const refresh = async () => (await request(ready, "POST", "kuvo/marketplace/refresh", undefined, { "x-kuvo-from": "app" })).json.refreshed;
  await until(() => held, "The resident did not check the catalog.");
  for (const route of ["kuvo/marketplace", "kuvo/marketplace?q=garden"]) {
    const page = await until(async () => {
      const page = await ask("GET", route);
      return area(page, "apps") && page;
    }, "The page did not open.");
    assert.equal(area(page, "agents"), undefined, "no bots are known, and the catalog has not answered");
    assert.ok(page.readAgainIn > 0);
  }
  held.end(signedCatalog(fixtureCatalog(fixtureRevision, [])));
  const empty = await until(async () => area(await ask("GET", "kuvo/marketplace"), "agents"), "The check did not finish.");
  assert.equal(empty.count, 0);
  assert.equal(empty.empty, "No ready-made bots yet.");
  assert.equal(empty.here, undefined);

  serve = res => res.writeHead(503).end();
  assert.equal(await refresh(), false);
  const behind = await ask("GET", "kuvo/marketplace");
  assert.equal(behind.page.catalogLate, "The catalog couldn’t be refreshed. Showing the last available copy.");
  const unread = area(behind, "agents");
  assert.equal(unread.here.problem, "The catalog download failed.");
  assert.equal(unread.empty, unread.here.problem);

  serve = res => res.end(signedCatalog(fixtureCatalog(fixtureRevision + 1)));
  assert.equal(await refresh(), true);
  const looks = listed => listed.items.map(row => [row.id, row.look]);
  const known = [[fixtureAgent.id, fixtureAgent.look]];
  assert.deepEqual(looks(area(await ask("GET", "kuvo/marketplace"), "agents")), known);
  assert.deepEqual(looks(area(await ask("GET", "kuvo/marketplace?q=garden"), "agents")), known);
  const unmatched = area(await ask("GET", "kuvo/marketplace?q=not-a-matching-bot"), "agents");
  assert.equal(unmatched.count, 1);
  assert.equal(unmatched.empty, "No bots match your search.");

  serve = res => res.writeHead(503).end();
  assert.equal(await refresh(), false);
  const kept = area(await ask("GET", "kuvo/marketplace"), "agents");
  assert.deepEqual(looks(kept), known);
  assert.equal(kept.here, undefined);
});

// The real resident installs the bot and its skill. A token integration needs no external
// connection until sign-in. Neither an edit nor a deletion may rewrite those installed copies.
test("Catalog edits and removals leave the added integration, skill and bot intact", { timeout: 90000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const original = fixtureCatalog();
  const app = { ...original.apps[0], id: "garden", title: "Garden", auth: "token", url: "https://garden.invalid/mcp" };
  original.apps = [app];
  original.skills = original.skills.filter(skill => fixtureAgent.skills.includes(skill.id));
  let published = original;
  const env = await catalogServer(t, (_req, res) => res.end(signedCatalog(published)));
  const lab = await computer("Lab", undefined, () => env);
  const { home } = lab;
  write(path.join(home, "bin", "bot-words.json"), fs.readFileSync(words));
  write(path.join(home, "box", "opencode.json"), "{}\n");
  const ready = await lab.start().ready();
  const ask = async (route, body, status = 200) => {
    const answer = await request(ready, body ? "POST" : "GET", `kuvo/${route}`, body, { "x-kuvo-from": "app" });
    assert.equal(answer.status, status, answer.text);
    return answer.json;
  };
  await until(() => fs.existsSync(keptCatalog(home)), "No catalog received.");
  const integration = "marketplace/apps/garden";
  await ask(`${integration}/add`, {});
  const agent = `marketplace/agents/${fixtureAgent.id}`;
  const computerKey = (await ask(agent)).computers[0].key;
  const options = await ask(`${agent}/options?computer=${encodeURIComponent(computerKey)}`);
  const { providerID, id } = options.models.find(each => each.providerID === "antigravity");
  const { bot } = await ask(`${agent}/add`, {
    version: fixtureAgent.version, computer: computerKey, request: "keep-garden-log-bot-request", model: { providerID, id },
  }, 201);
  const skill = `marketplace/skills/${fixtureAgent.skills[0]}`;
  const before = await ask(skill);
  assert.equal(before.installed, true);
  const folder = path.join(home, "bots", bot.id);
  const session = fs.readFileSync(path.join(folder, "session"), "utf8").trim();
  const instructions = () => JSON.parse(fs.readFileSync(path.join(home, "agents", "sessions", session, "agent.json"), "utf8")).kuvoInstructions["kuvo.bot"];
  const kept = instructions();
  assert.ok(kept.includes(fixtureAgent.instructions));
  const replacement = fixtureCatalog().skills.find(item => item.id !== fixtureAgent.skills[0]);
  const edited = {
    ...original, revision: fixtureRevision + 1,
    apps: [{ ...app, title: "Changed", url: "https://changed.invalid/mcp" }],
    skills: [{ ...original.skills[0], version: "2.0.0", files: replacement.files }],
    agents: [{ ...fixtureAgent, title: "Changed", instructions: "Changed." }],
  };
  const removed = { ...original, revision: fixtureRevision + 2, apps: [], agents: [], skills: [replacement] };
  for (published of [edited, removed]) {
    assert.equal((await ask("marketplace/refresh", {})).refreshed, true);
    const added = await ask(integration);
    assert.equal(added.installed, true);
    assert.equal(added.title, app.title);
    assert.equal(added.url, app.url);
    const installed = await ask(skill);
    assert.equal(installed.installed, true);
    assert.deepEqual(installed.files, before.files);
    assert.equal(installed.revision, before.revision);
    assert.equal(installed.available?.version, published.skills.find(s => s.id === fixtureAgent.skills[0])?.version);
    assert.equal((await ask("bots")).bots.find(row => row.id === bot.id).name, bot.name);
    assert.equal(instructions(), kept);
  }
  const page = await ask("marketplace");
  assert.equal(page.areas.find(area => area.id === "agents").count, 0);
  assert.equal(page.areas.find(area => area.id === "apps").items.find(item => item.id === app.id).added, true);
  assert.equal(page.areas.find(area => area.id === "skills").items.find(item => item.id === fixtureAgent.skills[0]).installed, true);
});

test("Add Agent offers the models that run here and makes its bot once, with its job, scope and a paused routine", { timeout: 90000 }, async t => {
  // (Its bot's conversation is a coding agent's: the scripted Antigravity's.)
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Lab");
  const { home } = lab;
  seedCatalog(home);
  write(path.join(home, "bin", "bot-words.json"), fs.readFileSync(words));
  write(path.join(home, "box", "opencode.json"), "{}\n");
  const ready = await lab.start().ready();
  const ask = (method, route, body) => request(ready, method, route, body, { "x-kuvo-from": "app" });
  const agent = `kuvo/marketplace/agents/${fixtureAgent.id}`;

  const details = await ask("GET", agent);
  assert.equal(details.status, 200, details.text);
  assert.deepEqual(details.json.actions, [{ id: "add", title: "Add Bot" }]);
  const here = details.json.computers[0].key;
  const options = await ask("GET", `${agent}/options?computer=${encodeURIComponent(here)}`);
  assert.equal(options.status, 200, options.text);
  // (Antigravity's, as this box offers it: its own list, or its default until it has listed them.)
  const offered = options.json.models.find(each => each.providerID === "antigravity");
  assert.ok(offered, JSON.stringify(options.json.models));
  const model = { providerID: offered.providerID, id: offered.id };
  assert.ok(options.json.models.every(each => each.providerID !== "auto" && !each.retiring && !each.hidden));
  assert.deepEqual(options.json.missing, []);
  assert.deepEqual(options.json.routines.map(each => [each.id, each.enabled]), [["weekly", false]]);
  assert.equal(options.json.blocked, undefined);

  const body = { computer: here, version: fixtureAgent.version, request: "stable-marketplace-request", model };
  // Making a bot, and with it installing shared skills, is the person's own: never an agent's.
  const denied = await request(ready, "POST", "kuvo/bots", {
    template: fixtureAgent.id, name: fixtureAgent.title, request: "not-a-desktop-request-id", model,
  });
  assert.equal(denied.status, 403, denied.text);
  const needed = await ask("GET", `kuvo/marketplace/skills/${fixtureAgent.skills[0]}`);
  assert.equal(needed.status, 200, needed.text);
  assert.equal(needed.json.installed, false, needed.text);
  const refusals = [
    [{ ...body, request: "another-marketplace-request", routines: ["nightly"] }, 400],
    [{ ...body, request: "another-marketplace-request", version: "0.9.0" }, 409],
    [{ ...body, request: "another-marketplace-request", model: { providerID: "antigravity", id: "not-here" } }, 422],
  ];
  for (const [given, status] of refusals) {
    const refused = await ask("POST", `${agent}/add`, given);
    assert.equal(refused.status, status, `${JSON.stringify(given)}: ${refused.text}`);
    if (status === 409) assert.equal(refused.json.message, "Review the current version before adding this bot.");
  }
  assert.ok(!fs.existsSync(path.join(home, "bots")) || fs.readdirSync(path.join(home, "bots")).every(name => !name.startsWith("bot_")), "nothing was made for those");

  const made = await ask("POST", `${agent}/add`, body);
  assert.equal(made.status, 201, made.text);
  const { bot } = made.json;
  assert.equal(made.json.firstMessage, null);
  assert.equal(bot.name, fixtureAgent.title);
  assert.deepEqual(bot.look, fixtureAgent.look);
  assert.equal(bot.personality, fixtureAgent.personality);
  assert.deepEqual(bot.model, model);
  assert.equal(bot.job, fixtureAgent.summary);
  assert.equal(bot.paused, true, "its routine waits until you turn it on");
  const folder = path.join(home, "bots", bot.id);
  const wakes = await until(() => { const { wakes } = wakesOf(home, bot.id); return wakes.length && wakes; }, "It has no wake-up.");
  assert.deepEqual(wakes.map(wake => wake.summary), [fixtureAgent.routines[0].title]);
  assert.match(wakes[0].name, /^\d+-[0-9a-f]{16}-1w$/);
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(folder, "workspace", ".kuvo-marketplace.json"), "utf8")),
    { agent: fixtureAgent.id, version: fixtureAgent.version, request: body.request, apps: [], skills: fixtureAgent.skills });
  // Told who it is and what it does, in Kuvo's instructions for its conversation.
  const session = fs.readFileSync(path.join(folder, "session"), "utf8").trim();
  const kept = path.join(home, "agents", "sessions", session, "agent.json");
  const told = fs.existsSync(kept) ? JSON.parse(fs.readFileSync(kept, "utf8")).kuvoInstructions?.["kuvo.bot"] ?? "" : "";
  assert.ok(told.includes(fixtureAgent.instructions), told);

  // The same request again: the same bot, made once.
  const again = await ask("POST", `${agent}/add`, body);
  assert.equal(again.status, 201, again.text);
  assert.equal(again.json.bot.id, bot.id);
  assert.equal(fs.readdirSync(path.join(home, "bots")).filter(name => name.startsWith("bot_")).length, 1);

  // The released New Bot route uses the very same catalog install, including the scope,
  // routines and kept instructions. The same Add ID works from either screen.
  const fromNew = {
    template: fixtureAgent.id, name: "My garden", request: "stable-new-bot-request-id", model,
    job: { line: "Keep daily garden notes", details: "Record the flowers." },
    personality: null,
  };
  const created = await ask("POST", "kuvo/bots", fromNew);
  assert.equal(created.status, 201, created.text);
  const newBot = created.json.bot;
  assert.equal(newBot.name, fromNew.name);
  assert.equal(newBot.job, fromNew.job.line);
  assert.equal(newBot.jobDetails, fromNew.job.details);
  assert.equal(newBot.personality, undefined);
  assert.deepEqual(newBot.look, fixtureAgent.look);
  assert.equal(newBot.paused, true);
  assert.match(created.json.firstMessage, /Record the flowers/);
  const newFolder = path.join(home, "bots", newBot.id);
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(newFolder, "workspace", ".kuvo-marketplace.json"), "utf8")),
    { agent: fixtureAgent.id, version: fixtureAgent.version, request: fromNew.request, apps: [], skills: fixtureAgent.skills });
  const fromMarketplace = await ask("POST", `${agent}/add`, { ...body, request: fromNew.request });
  assert.equal(fromMarketplace.status, 201, fromMarketplace.text);
  assert.equal(fromMarketplace.json.bot.id, newBot.id);
  assert.equal(fs.readdirSync(path.join(home, "bots")).filter(name => name.startsWith("bot_")).length, 2);

});

// Two real residents: the member asks the main to keep the agent's skills and make the bot
// there, and reads the main's offered models and installed bot through peer mail.
test("Marketplace can add an agent on another computer", { timeout: 120000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true, presenceEvents: true });
  // Lab already has a newer list. The integration offers are local to each
  // computer, while adding a bot and keeping its skill still work across them.
  const studio = await computer("Studio"), lab = await computer("Lab");
  seedCatalog(studio.home);
  const newer = fixtureCatalog(fixtureRevision + 1);
  newer.apps = [{ ...newer.apps[0], id: "lab-only", url: "https://lab.invalid/mcp" }];
  write(keptCatalog(lab.home), signedCatalog(newer));
  for (const { home } of [studio, lab]) {
    write(path.join(home, "bin", "bot-words.json"), fs.readFileSync(words));
    write(path.join(home, "box", "opencode.json"), "{}\n");
  }
  const primary = studio.connect(await studio.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main computer did not claim a relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const member = lab.connect(await lab.start().ready());
  const app = { "x-kuvo-from": "app" };
  const agent = `kuvo/marketplace/agents/${fixtureAgent.id}`;
  const key = setup.you.key;
  await until(async () => {
    const details = await member("GET", agent, undefined, app);
    assert.equal(details.status, 200, details.text);
    return details.json.computers.find(c => c.key === key)?.available;
  }, "Lab never heard of Studio's Marketplace.", 30000);
  const labOffer = "kuvo/marketplace/apps/lab-only";
  assert.equal((await member("GET", labOffer, undefined, app)).status, 200);
  assert.equal((await primary("GET", labOffer, undefined, app)).status, 404);
  const far = await member("GET", `${agent}/options?computer=${encodeURIComponent(key)}`, undefined, app);
  assert.equal(far.status, 200, far.text);
  const own = await primary("GET", `${agent}/options?computer=${encodeURIComponent(key)}`, undefined, app);
  assert.equal(own.status, 200, own.text);
  assert.deepEqual(far.json, own.json);
  const offered = far.json.models.find(each => each.providerID === "antigravity");
  assert.ok(offered, JSON.stringify(far.json.models));
  const model = { providerID: offered.providerID, id: offered.id };
  const body = { computer: key, version: fixtureAgent.version, request: "remote-marketplace-request", model };
  const refused = await member("POST", `${agent}/add`, {
    ...body, request: "remote-marketplace-refusal", model: { providerID: model.providerID, id: "not-here" },
  }, app);
  assert.equal(refused.status, 422, refused.text);
  assert.equal(refused.json.message, "Choose a model and account available on this computer.");
  const made = await member("POST", `${agent}/add`, body, app);
  assert.equal(made.status, 201, made.text);
  assert.equal(made.json.bot.name, fixtureAgent.title);
  assert.deepEqual(made.json.bot.model, model);
  const id = made.json.bot.id;
  const folder = path.join(studio.home, "bots", id);
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(folder, "workspace", ".kuvo-marketplace.json"), "utf8")),
    { agent: fixtureAgent.id, version: fixtureAgent.version, request: body.request, apps: [], skills: fixtureAgent.skills });
  const again = await member("POST", `${agent}/add`, body, app);
  assert.equal(again.status, 201, again.text);
  assert.equal(again.json.bot.id, id);
  assert.equal(fs.readdirSync(path.join(studio.home, "bots")).filter(name => name.startsWith("bot_")).length, 1);
  assert.ok(!fs.existsSync(path.join(lab.home, "bots")) || fs.readdirSync(path.join(lab.home, "bots")).every(name => !name.startsWith("bot_")));
  const listed = await until(async () => {
    const details = await member("GET", agent, undefined, app);
    assert.equal(details.status, 200, details.text);
    return details.json.bots.find(bot => bot.id === id);
  }, "Lab never listed the installed agent on Studio.", 30000);
  assert.deepEqual(listed, { id, name: fixtureAgent.title, computer: key });
  // The skill kept by Studio travels back in the signed shared state before Lab can use it.
  await until(async () => {
    const skill = await member("GET", `kuvo/marketplace/skills/${fixtureAgent.skills[0]}`, undefined, app);
    assert.equal(skill.status, 200, skill.text);
    return skill.json.installed === true;
  }, "Lab did not receive the required skill from Studio.", 30000);

  const labKey = (await member("GET", "kuvo/setup")).json.you.key;
  await until(async () => {
    const details = await primary("GET", agent, undefined, app);
    return details.json.computers.find(c => c.key === labKey)?.available;
  }, "Studio never heard of Lab's Marketplace.", 30000);
  const otherOptions = await primary("GET", `${agent}/options?computer=${encodeURIComponent(labKey)}`, undefined, app);
  assert.equal(otherOptions.status, 200, otherOptions.text);
  const otherModel = otherOptions.json.models.find(each => each.providerID === "antigravity");
  assert.ok(otherModel, JSON.stringify(otherOptions.json.models));
  const otherBody = { ...body, computer: labKey, request: "remote-marketplace-agent-on-lab", model: { providerID: otherModel.providerID, id: otherModel.id } };
  const other = await primary("POST", `${agent}/add`, otherBody, app);
  assert.equal(other.status, 201, other.text);
  assert.notEqual(other.json.bot.id, id);
  assert.equal(fs.readdirSync(path.join(lab.home, "bots")).filter(name => name.startsWith("bot_")).length, 1);
  assert.equal(JSON.parse(fs.readFileSync(path.join(lab.home, "bots", other.json.bot.id, "workspace", ".kuvo-marketplace.json"), "utf8")).request, otherBody.request);
});

// Two computers with the same server name, and a catalog app of that name too. The
// computer-qualified IDs must survive listing from either computer and route removal to the owner.
test("Integrations lists commands from both computers and removes only the chosen row", { timeout: 120000 }, async t => {
  const { computer, leases } = await bench(t, { presenceEvents: true });
  const studio = await computer("Studio"), lab = await computer("Lab");
  const seed = { mcp: { servers: { github: { type: "local", command: ["fixture-tool"], disabled: true } } } };
  for (const { home } of [studio, lab]) {
    write(path.join(home, "box", "opencode.json"), JSON.stringify(seed));
  }
  write(path.join(studio.home, "box", "opencode.json"), JSON.stringify({ mcp: { servers: {
    ...seed.mcp.servers,
    "private-link": { type: "remote", url: "https://fixture-user:fixture-password@private.invalid/fixture-path?key=fixture-query#fixture-fragment",
      headers: { "X-Key": "fixture-header" }, disabled: true },
  } } }));
  const primary = studio.connect(await studio.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main computer did not claim a relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const member = lab.connect(await lab.start().ready());
  const app = { "x-kuvo-from": "app" };
  const studioKey = setup.you.key;
  const labKey = (await member("GET", "kuvo/setup")).json.you.key;
  const browse = "kuvo/marketplace";
  const area = await until(async () => {
    const listed = await member("GET", browse, undefined, app);
    assert.equal(listed.status, 200, listed.text);
    const apps = listed.json.areas.find(a => a.id === "apps");
    return apps.items.filter(i => i.server === "github").length === 2 && apps.items.some(i => i.server === "private-link") && apps;
  }, "Lab did not gather Studio's local integration.", 30000);
  const rows = area.items.filter(i => i.server === "github");
  const expected = [
    [`local:${studioKey}:github`, studioKey, "Studio", "off", true],
    [`local:${labKey}:github`, labKey, "Lab", "off", true],
  ].sort();
  assert.deepEqual(rows.map(r => [r.id, r.computer, r.computerName, r.connection, r.added]).sort(), expected);
  assert.equal(area.items.find(i => i.id === "github").kind, "web");
  assert.equal(area.items.find(i => i.id === "github").added, false);
  const privateLink = area.items.find(i => i.server === "private-link");
  assert.equal(privateLink.computer, studioKey);
  assert.equal(privateLink.address, "https://private.invalid");
  for (const secret of ["fixture-user", "fixture-password", "fixture-path", "fixture-query", "fixture-fragment", "fixture-header"]) {
    assert.ok(!JSON.stringify(privateLink).includes(secret));
  }
  const removedLink = await member("DELETE", `${browse}/apps/${encodeURIComponent(privateLink.id)}`, undefined, app);
  assert.equal(removedLink.status, 200, removedLink.text);
  const filtered = await member("GET", browse + "?added=true", undefined, app);
  assert.equal(filtered.status, 200, filtered.text);
  assert.deepEqual(filtered.json.areas[0].items.map(r => r.id).sort(), rows.map(r => r.id).sort());
  assert.equal(filtered.json.areas[0].filteredLine, "2 added integrations");
  assert.equal(offShape("GET", browse, filtered), null);
  const removed = await member("DELETE", `${browse}/apps/${encodeURIComponent(`local:${studioKey}:github`)}`, undefined, app);
  assert.equal(removed.status, 200, removed.text);
  const after = await member("GET", browse + "?added=true", undefined, app);
  assert.equal(after.status, 200, after.text);
  assert.deepEqual(after.json.areas[0].items.map(r => r.id), [`local:${labKey}:github`]);
  const added = await member("POST", `${browse}/apps/custom`, { input: "fixture-tool --read-only", title: "Remote Tool", computer: studioKey }, app);
  assert.equal(added.status, 200, added.text);
  assert.equal(added.json.id, `local:${studioKey}:Remote-Tool`);
  assert.equal(added.json.computer, studioKey);
  assert.equal(offShape("POST", `${browse}/apps/custom`, added), null);
  const checked = await member("POST", `${browse}/apps/custom`, { input: "other-tool", title: "Remote Tool", computer: studioKey, check: true }, app);
  assert.equal(checked.status, 200, checked.text);
  assert.equal(checked.json.kind, "local");
  assert.equal(checked.json.title, "Remote Tool");
  assert.equal(checked.json.nameTaken, true);
  assert.equal(checked.json.computer, studioKey);
  assert.equal(offShape("POST", `${browse}/apps/custom`, checked), null);
  const onLab = await member("GET", browse, undefined, app);
  assert.equal(onLab.status, 200, onLab.text);
  const remoteRows = onLab.json.areas[0].items.filter(r => r.server === "Remote-Tool");
  assert.deepEqual(remoteRows.map(r => [r.id, r.computer]), [[added.json.id, studioKey]]);
  const settings = computer => settingsOf(computer.home);
  assert.deepEqual(settings(studio).mcp.servers["Remote-Tool"].command, ["fixture-tool", "--read-only"]);
  assert.equal(settings(lab).mcp.servers["Remote-Tool"], undefined);
  const onStudio = await primary("GET", browse, undefined, app);
  assert.equal(onStudio.status, 200, onStudio.text);
  assert.equal(onStudio.json.areas[0].items.find(r => r.id === `local:${studioKey}:github`), undefined);
});
