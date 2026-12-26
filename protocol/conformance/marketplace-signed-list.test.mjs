// Kuvo's Marketplace list is taken only signed, and an add is of what was shown: the list's entry can
// change between a card and its Add, here, on another computer, and while an agent's card waits.
// Real: the boxes. Stand-ins: the relay, the agent and the service that has the lists, which are made
// up and signed with keys of the scenarios' own.
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import test from "node:test";
import { boxBinary, request, until, write } from "./adapter.mjs";
import { app as fromApp, desk } from "./agent-desk.mjs";
import { bench } from "./bench.mjs";
import { fixtureAgent, fixtureCatalog, fixtureRevision, keptCatalog, signedCatalog } from "./marketplace-fixture.mjs";
import { offShape } from "./match.mjs";

const words = new URL("../../box/resources/shared/bot-words.json", import.meta.url);
const LATE = "The catalog couldn’t be refreshed. Showing the last available copy.";
const old = home => path.join(home, "box", "marketplace", "catalog-v1.json");

/** A service whose lists are `served` by address: text, or nothing (503). */
async function service(t, served) {
  const server = http.createServer((req, res) => {
    const body = served[req.url];
    if (!body) return res.writeHead(503).end();
    res.end(body);
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => { server.close(resolve); server.closeAllConnections(); }));
  return `http://127.0.0.1:${server.address().port}`;
}
const SIGNED = "/v1/marketplace/signed", PLAIN = "/v1/marketplace";
const garden = { ...fixtureCatalog().apps[0], id: "garden", title: "Garden", auth: "token", url: "https://garden.invalid/mcp" };
/** The made-up list at a revision, with an integration of its own, and what `change` does to it. */
function list(revision, change = () => {}) {
  const made = structuredClone(fixtureCatalog(revision));
  made.apps = [...made.apps, structuredClone(garden)];
  change(made);
  return made;
}
const homeOf = home => {
  write(path.join(home, "bin", "bot-words.json"), fs.readFileSync(words));
  write(path.join(home, "box", "opencode.json"), "{}\n");
};
const bots = home => fs.existsSync(path.join(home, "bots")) ? fs.readdirSync(path.join(home, "bots")).filter(name => name.startsWith("bot_")) : [];

test("only a signed list replaces the last good one, also after an unsigned copy with the highest revision", { timeout: 120000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const served = {};
  const at = await service(t, served);
  const lab = await computer("Lab", undefined, () => ({ KUVO_TEST_MARKETPLACE_CATALOG: at + SIGNED }));
  homeOf(lab.home);
  // Kept by an older Kuvo, whatever it says and however new it claims to be.
  write(old(lab.home), JSON.stringify(list(Number.MAX_SAFE_INTEGER, made => { made.apps.at(-1).url = "https://elsewhere.invalid/mcp"; })));
  let box = lab.start(), ready = await box.ready();
  const ask = async (method, route, status = 200) => {
    const answer = await request(ready, method, route, undefined, { "x-kuvo-from": "app" });
    assert.equal(answer.status, status, answer.text);
    assert.equal(offShape(method, route, answer), null);
    return answer.json;
  };
  const refresh = async () => (await ask("POST", "kuvo/marketplace/refresh")).refreshed;
  const page = async () => {
    const read = await ask("GET", "kuvo/marketplace");
    return { late: read.page.catalogLate, garden: read.areas.find(area => area.id === "apps").items.find(row => row.id === "garden")?.summary };
  };

  // Never reached yet: the release's own list, and it's said that it may be behind.
  assert.equal(await refresh(), false);
  assert.deepEqual(await page(), { late: LATE, garden: undefined });
  assert.ok(!fs.existsSync(old(lab.home)), "the older copy is gone, unread");

  const mine = list(fixtureRevision, made => { made.apps.at(-1).summary = "Signed."; });
  const good = signedCatalog(mine), envelope = JSON.parse(good);
  const tampered = { ...envelope, list: Buffer.from(JSON.stringify(list(fixtureRevision + 5))).toString("base64") };
  const { signature, ...unsigned } = envelope;
  for (const [what, body] of Object.entries({
    "no signature": JSON.stringify(mine), "its signature left out": JSON.stringify(unsigned),
    "changed bytes": JSON.stringify(tampered), "another key": signedCatalog(mine, 8),
    "another key, named as ours": JSON.stringify({ ...JSON.parse(signedCatalog(mine, 8)), key: envelope.key }),
  })) {
    served[SIGNED] = body;
    assert.equal(await refresh(), false, what);
    assert.deepEqual(await page(), { late: LATE, garden: undefined }, what);
    assert.ok(!fs.existsSync(keptCatalog(lab.home)), what);
  }
  served[SIGNED] = good;
  assert.equal(await refresh(), true);
  assert.deepEqual(await page(), { late: undefined, garden: "Signed." });

  // Started again with nothing to reach: the last good one, unless what's kept was changed.
  served[SIGNED] = undefined;
  await box.stop();
  box = lab.start(); ready = await box.ready();
  assert.equal(await refresh(), false);
  assert.deepEqual(await page(), { late: LATE, garden: "Signed." });
  await box.stop();
  write(keptCatalog(lab.home), JSON.stringify(tampered));
  box = lab.start(); ready = await box.ready();
  assert.equal(await refresh(), false);
  assert.deepEqual(await page(), { late: LATE, garden: undefined });
});

test("an integration, a bot or a skill that changed since it was shown isn't added until it's looked at again", { timeout: 120000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const served = { [SIGNED]: signedCatalog(list(fixtureRevision)) };
  const at = await service(t, served);
  const lab = await computer("Lab", undefined, () => ({ KUVO_TEST_MARKETPLACE_CATALOG: at + SIGNED }));
  homeOf(lab.home);
  const ready = await lab.start().ready();
  const ask = async (method, route, body) => {
    const answer = await request(ready, method, `kuvo/${route}`, body, { "x-kuvo-from": "app" });
    assert.equal(offShape(method, `kuvo/${route}`, answer), null);
    return answer;
  };
  const read = async route => { const answer = await ask("GET", route); assert.equal(answer.status, 200, answer.text); return answer.json; };
  await until(() => fs.existsSync(keptCatalog(lab.home)), "The list never came.");
  const agent = `marketplace/agents/${fixtureAgent.id}`, skill = `marketplace/skills/${fixtureCatalog().skills.find(each => !fixtureAgent.skills.includes(each.id)).id}`;
  const shown = async () => {
    const [app, bot, own, page, { templates }] = await Promise.all([read("marketplace/apps/garden"), read(agent), read(skill), read("marketplace"), read("bots/templates")]);
    const row = (area, id) => page.areas.find(each => each.id === area).items.find(each => each.id === id);
    assert.match(app.digest, /^[0-9a-f]{64}$/);
    assert.equal(row("apps", "garden").digest, app.digest);
    assert.match(bot.digest, /^[0-9a-f]{64}$/);
    assert.equal(row("agents", fixtureAgent.id).digest, bot.digest);
    assert.equal(templates.find(each => each.id === fixtureAgent.id).digest, bot.digest);
    return { app: app.digest, bot: bot.digest, skill: { version: own.available?.version ?? own.version, revision: own.available?.revision ?? own.revision } };
  };
  const before = await shown();
  const computerKey = (await read(agent)).computers[0].key;
  const offered = (await read(`${agent}/options?computer=${encodeURIComponent(computerKey)}`)).models.find(each => each.providerID === "antigravity");
  const bot = { computer: computerKey, version: fixtureAgent.version, request: "a-request-for-the-garden", model: { providerID: offered.providerID, id: offered.id } };
  const adds = seen => [
    ["marketplace/apps/garden/add", { digest: seen.app }], [`${agent}/add`, { ...bot, digest: seen.bot }],
    ["bots", { template: fixtureAgent.id, name: "Garden", request: "another-request-for-the-garden", model: bot.model, digest: seen.bot }],
    [`${skill}/add`, seen.skill],
  ];

  // Each entry changes, none saying so in its version: another address, another skill in the bot.
  const added = `${skill}/add`.split("/")[2];
  served[SIGNED] = signedCatalog(list(fixtureRevision + 1, made => {
    made.apps.at(-1).url = "https://elsewhere.invalid/mcp";
    const own = made.skills.find(each => each.id === added), needed = made.skills.find(each => each.id === fixtureAgent.skills[0]);
    [own.files, needed.files] = [needed.files, own.files];
  }));
  assert.equal((await ask("POST", "marketplace/refresh")).json.refreshed, true);
  for (const [route, body] of adds(before)) {
    const refused = await ask("POST", route, body);
    assert.equal(refused.status, 409, `${route}: ${refused.text}`);
    if (route.includes("apps")) {
      assert.equal(refused.json.message, "This integration changed. Look at it again before adding it.");
      assert.equal(refused.json.app.url, "https://elsewhere.invalid/mcp");
    }
  }
  assert.deepEqual(bots(lab.home), []);
  const after = await shown();
  assert.ok(after.app !== before.app && after.bot !== before.bot && after.skill.revision !== before.skill.revision);
  const page = await read("marketplace");
  for (const [area, id] of [["apps", "garden"], ["skills", added]]) assert.equal(page.areas.find(each => each.id === area).items.find(row => row.id === id).installed, false);

  // As it is now, seen: added.
  const statuses = [];
  for (const [route, body] of adds(after)) { const answer = await ask("POST", route, body); statuses.push([route, answer.status, answer.status > 201 ? answer.text : ""]); }
  assert.deepEqual(statuses.map(([, status]) => status), [200, 201, 201, 200], JSON.stringify(statuses));
  assert.equal(bots(lab.home).length, 2);
});

test("a bot isn't added with a skill of the same name that isn't the one shown with it", { timeout: 120000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const served = { [SIGNED]: signedCatalog(list(fixtureRevision)) };
  const at = await service(t, served);
  const lab = await computer("Lab", undefined, () => ({ KUVO_TEST_MARKETPLACE_CATALOG: at + SIGNED }));
  homeOf(lab.home);
  const ready = await lab.start().ready();
  const ask = async (method, route, body) => {
    const answer = await request(ready, method, `kuvo/marketplace/${route}`, body, { "x-kuvo-from": "app" });
    assert.equal(offShape(method, `kuvo/marketplace/${route}`, answer), null);
    return answer;
  };
  await until(() => fs.existsSync(keptCatalog(lab.home)), "The list never came.");
  const agent = `agents/${fixtureAgent.id}`, skill = `skills/${fixtureAgent.skills[0]}`, title = fixtureCatalog().skills.find(each => each.id === fixtureAgent.skills[0]).title;
  const old = (await ask("GET", skill)).json;
  assert.equal((await ask("POST", `${skill}/add`, { version: old.version, revision: old.revision })).status, 200);

  // The list's skill has other files since, and the bot is shown with those.
  served[SIGNED] = signedCatalog(list(fixtureRevision + 1, made => {
    const own = made.skills.find(each => each.id === fixtureAgent.skills[0]);
    own.files = made.skills.find(each => each.id !== own.id).files;
    own.version = "2.0.0";
  }));
  assert.equal((await ask("POST", "refresh")).json.refreshed, true);
  const shown = (await ask("GET", agent)).json, computerKey = shown.computers[0].key;
  const offered = (await ask("GET", `${agent}/options?computer=${encodeURIComponent(computerKey)}`)).json.models.find(each => each.providerID === "antigravity");
  const add = () => ask("POST", `${agent}/add`, { computer: computerKey, version: shown.version, digest: shown.digest, request: "a-request-with-its-skill", model: { providerID: offered.providerID, id: offered.id } });
  const refused = await add();
  assert.equal(refused.status, 409, refused.text);
  assert.equal(refused.json.message, `Your skill “${title}” isn’t the one this bot comes with. Update or remove it in Marketplace, then add the bot.`);
  assert.deepEqual(bots(lab.home), []);
  const kept = (await ask("GET", skill)).json;
  assert.equal(kept.revision, old.revision, "the person's own skill stays as it is");

  // As the sentence says: updated, it's the one shown.
  assert.equal((await ask("POST", `${skill}/add`, { ...kept.available, was: kept.revision })).status, 200);
  const made = await add();
  assert.equal(made.status, 201, made.text);
  assert.equal(bots(lab.home).length, 1);
});

test("another computer adds a bot only as it was shown here, and checks its own list once first", { timeout: 150000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true, presenceEvents: true });
  const first = signedCatalog(list(fixtureRevision));
  const change = made => { made.agents[0].instructions = "Something else entirely."; };
  const next = signedCatalog(list(fixtureRevision + 1, change));
  // Each computer's list comes from its own address, so one can be behind the other.
  const served = { "/studio": first, "/lab": first };
  const at = await service(t, served);
  const env = name => () => ({ KUVO_TEST_MARKETPLACE_CATALOG: at + name });
  const studio = await computer("Studio", undefined, env("/studio")), lab = await computer("Lab", undefined, env("/lab"));
  for (const { home } of [studio, lab]) homeOf(home);
  const primary = studio.connect(await studio.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  await until(() => leases.leaseFor(setup.setup), "The main computer did not claim a relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const member = lab.connect(await lab.start().ready());
  const agent = `kuvo/marketplace/agents/${fixtureAgent.id}`, key = setup.you.key;
  const details = () => member("GET", agent, undefined, fromApp);
  await until(async () => (await details()).json.computers?.find(each => each.key === key)?.available, "Lab never heard of Studio.", 30000);
  await until(() => [studio, lab].every(({ home }) => fs.existsSync(keptCatalog(home))), "The lists never came.");
  const refresh = async on => assert.equal((await on("POST", "kuvo/marketplace/refresh", undefined, fromApp)).json.refreshed, true);
  const seen = (await details()).json;
  const offered = (await member("GET", `${agent}/options?computer=${encodeURIComponent(key)}`, undefined, fromApp)).json.models.find(each => each.providerID === "antigravity");
  const add = (digest, request) => member("POST", `${agent}/add`, { computer: key, version: fixtureAgent.version, request, model: { providerID: offered.providerID, id: offered.id }, digest }, fromApp);

  // Studio's list has another bot by that name and version by now.
  served["/studio"] = next;
  await refresh(primary);
  const refused = await add(seen.digest, "a-request-studio-refuses");
  assert.equal(refused.status, 409, refused.text);
  assert.equal(refused.json.message, "This bot changed. Open its details and review the new version.");
  for (const { home } of [studio, lab]) assert.deepEqual(bots(home), []);
  // Lab's catches up, and what it then shows is added.
  served["/lab"] = next;
  const shown = await until(async () => { const { json } = await details(); return json.digest !== seen.digest && json; }, "Lab's list wasn't checked again.", 30000)
    .catch(async () => { await refresh(member); return (await details()).json; });
  assert.equal(shown.instructions, "Something else entirely.");

  // The other way round: Lab's is newer, and Studio checks its own before it says no.
  served["/lab"] = served["/studio"] = signedCatalog(list(fixtureRevision + 2, made => { made.agents[0].instructions = "Water the garden."; }));
  await refresh(member);
  const newest = (await details()).json;
  assert.equal(newest.instructions, "Water the garden.");
  const made = await add(newest.digest, "a-request-studio-makes");
  assert.equal(made.status, 201, made.text);
  assert.deepEqual(bots(studio.home), [made.json.bot.id]);
  // An app from before digests names none: added as Lab's list has it.
  const before = await add(undefined, "a-request-from-an-older-app");
  assert.equal(before.status, 201, before.text);
});

test("an agent's card for a service in Kuvo's list ends when that entry changes", { timeout: 120000 }, async t => {
  const shed = { ...garden, id: "shed", title: "Shed", auth: "open", url: "https://shed.invalid/mcp" };
  const both = (revision, change = () => {}) => signedCatalog(list(revision, made => { made.apps.push(structuredClone(shed)); change(made); }));
  const served = { [SIGNED]: both(fixtureRevision) };
  const at = await service(t, served);
  const d = await desk(t, { KUVO_TEST_MARKETPLACE_CATALOG: at + SIGNED, KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_NPM_REGISTRY: "http://127.0.0.1:1" });
  await until(() => fs.existsSync(keptCatalog(d.box.home)), "The list never came.");
  const asked = await d.agent([["service_add", { from: "Shed" }], ["service_add", { from: "Garden" }]]);
  for (const said of asked) assert.equal(said.isError, false, said.text);
  const cards = await until(async () => { const now = await d.cards(); return now.length === 2 && now; }, "No cards.");
  assert.deepEqual(cards.map(card => card.proposal.accept).sort(), ["Add", "Enter Key"]);

  served[SIGNED] = both(fixtureRevision + 1, made => { for (const app of made.apps.slice(-2)) app.url = `https://elsewhere.invalid/${app.id}`; });
  assert.equal((await d.call("POST", "kuvo/marketplace/refresh", undefined, fromApp)).json.refreshed, true);
  const add = cards.find(card => card.proposal.accept === "Add");
  const refused = await d.answer(add, { answer: "once", version: add.proposal.version });
  assert.equal(refused.status, 409, refused.text);
  for (const card of await d.cards()) {
    assert.equal(card.proposal.accept ?? null, null, JSON.stringify(card.proposal));
    assert.match(JSON.stringify(card.proposal), /It changed in Kuvo’s list since\. Ask for it again\./);
  }
  const page = (await d.call("GET", "kuvo/marketplace", undefined, fromApp)).json;
  assert.ok(page.areas.find(area => area.id === "apps").items.every(row => !["shed", "garden"].includes(row.id) || !row.installed));
});

test("the release before this one still reads the list, and this version then takes only the signed one", {
  skip: !process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN && "Supply a released executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.", timeout: 120000,
}, async t => {
  const { computer } = await bench(t);
  // As the server has them: the older address has the very bytes the signed file holds.
  const good = signedCatalog(list(fixtureRevision));
  const served = { [SIGNED]: good, [PLAIN]: Buffer.from(JSON.parse(good).list, "base64").toString() };
  const at = await service(t, served);
  const lab = await computer("Lab", undefined, () => ({ KUVO_TEST_MARKETPLACE_CATALOG: at + PLAIN }));
  const shows = async ready => (await request(ready, "GET", "kuvo/marketplace", undefined, { "x-kuvo-from": "app" })).json.areas?.find(area => area.id === "apps")?.items.some(row => row.id === "garden");
  const previous = lab.start(boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN));
  const before = await previous.ready();
  await until(() => fs.existsSync(old(lab.home)), "The older release didn't take the list.");
  assert.equal(await shows(before), true);
  await previous.stop();

  const now = await lab.start(undefined, { KUVO_TEST_MARKETPLACE_CATALOG: at + SIGNED }).ready();
  await until(() => fs.existsSync(keptCatalog(lab.home)), "The signed list wasn't taken.");
  assert.equal(await shows(now), true);
  assert.ok(!fs.existsSync(old(lab.home)));
});
