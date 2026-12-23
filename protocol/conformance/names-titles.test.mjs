// Display titles belong to the answering computer, including plan and work-account names.
import assert from "node:assert/strict";
import path from "node:path";
import { test } from "node:test";
import { request, until, write, openLine } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { seedAcpSession } from "./acp.mjs";
import { offShape } from "./match.mjs";

const app = { "x-kuvo-from": "app" };

test("work names native accounts by plan and sign-in and retains an unknown provider's name", async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("Names");
  const bot = "bot_names", folder = path.join(here.home, "bots", bot), starter = "ses_names";
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: "Names" }));
  write(path.join(folder, "session"), starter);
  write(path.join(folder, "workspace", "README.md"), "Fixture\n");
  const models = [
    { id: "github-copilot", name: "GitHub Copilot" },
    { id: "constructor", name: "Constructor Account" },
    { id: "new-provider", name: "New Provider", metadata: { source: "agent", accountLabel: " Work " } },
  ];
  here.engine.integrations.push(...models);
  here.agents.seed(starter, { title: "Names", directory: path.join(folder, "workspace") });
  for (const [index, provider] of models.entries()) {
    seedAcpSession(here.home, `ses_named${index}`, provider.id, { title: provider.name, directory: here.home,
      model: "test-model", updated: 100 + index, metadata: { kuvo: { by: { bot, name: "Names" }, startedBy: starter } } });
  }
  here.agents.seed("ses_agynamed", { metadata:{kuvo:{by:{bot,name:"Names"},startedBy:starter}}, title:"Antigravity work" });
  const listener = await here.start().ready();
  const route = `kuvo/work?bot=${bot}`;
  const answer = await until(async () => {
    // The same titles for every caller, marked or not.
    const reply = await request(listener, "GET", route);
    return reply.status === 200 && reply.json.sessions?.length === 4 && reply.json.sessions?.every(row => row.account) && reply;
  }, () => "The fixture accounts did not arrive: " + JSON.stringify(here.engine.asked.filter(row => row.path.includes("integration"))), 15000, 250);
  assert.equal(offShape("GET", route, answer), null);
  assert.deepEqual(Object.fromEntries(answer.json.sessions.map(row => [row.session, row.provider])), {
    ses_agynamed: "antigravity", ses_named0: "copilot", ses_named1: undefined, ses_named2: undefined,
  });
  const accounts = Object.fromEntries(answer.json.sessions.map(row => [row.session, row.account]));
  const catalog = await request(listener, "GET", "kuvo/agents/api/integration", undefined, app);
  assert.equal(catalog.status, 200, catalog.text);
  const { name, metadata: agy } = catalog.json.data.find(row => row.id === "antigravity");
  assert.equal(agy.accountID, "default");
  assert.ok(agy.plan == null);
  assert.ok(agy.accountShortName?.trim());
  // The work row must carry both names from the same sign-in, whatever its current plan says.
  assert.equal(accounts.ses_agynamed.name, name);
  assert.equal(accounts.ses_agynamed.title, agy.accountName);
  assert.equal(accounts.ses_agynamed.shortName, agy.accountShortName);
  assert.equal(accounts.ses_agynamed.label, undefined);
  for (const [index, model] of models.entries()) {
    const account = accounts[`ses_named${index}`];
    assert.equal(account.name, model.name);
    assert.equal(account.label, model.metadata?.accountLabel.trim());
    assert.equal(account.shortName, undefined);
  }
  await t.test("account titles by provider", () => {
    const titles = Object.fromEntries(models.map(({ id }, index) => [id, accounts[`ses_named${index}`].title]));
    assert.equal(name, "Antigravity");
    assert.deepEqual({ ...titles, "antigravity": agy.accountName }, {
      "antigravity": `${name} · ${agy.accountShortName}`,
      "github-copilot": "Copilot",
      constructor: models[1].name,
      "new-provider": `${models[2].name} · ${models[2].metadata.accountLabel.trim()}`,
    });
  });
});

test("computer plan names and spend names distinguish ChatGPT from Codex", { timeout: 60000 }, async t => {
  const { computer, relay } = await bench(t, { agents: true });
  const here = await computer("PlanNames");
  const {member} = seedPeerSetup(here.home, relay.url);
  const read = Date.now()-1000, reset = Date.now()+3600000;
  const accounts = [
    {provider:'openai',service:'codex',identity:'abcdefabcdefabcd'},
    {provider:'kimi',service:'kimi-code',identity:'bcdefabcdefabcde'},
  ].map(account => ({ ...account, checked:read, windows:[{id:'week',used:.25,minutes:10080,read,source:'usage',resetsAt:reset}] }));
  write(path.join(here.home,'agents','limits-peers.json'), JSON.stringify({peers:{[member.key]:{name:member.name,heard:read,accounts}}}));
  const listener = await here.start().ready();
  const route = 'kuvo/agents/api/kuvo/limits';
  await until(async () => {
    const reply = await request(listener, 'GET', route, undefined, app);
    return reply.json?.data?.rows.some(row => row.service === 'kimi-code' && row.boxes.some(box => box.key===member.key)) && reply;
  }, 'The fixture plan reading did not arrive',20000,100);
  const events = await openLine(listener, '', 'kuvo/computers/events', app, 45000);
  t.after(() => events.close());
  assert.equal(events.status, 200);
  const expected = [{id:'codex',title:'ChatGPT'}, {id:'kimi-code',title:'Kimi-code'}];
  const plansOf = value => value.computers?.find(row=>row.key===member.key)?.limitServices ?? [];
  const listed = await until(async()=>{
    const reply = await request(listener, 'GET', 'kuvo/computers', undefined, app);
    return reply.status===200 && plansOf(reply.json).length===2 && reply;
  }, 'The computer did not list the retained plans',20000,100);
  assert.equal(offShape('GET','kuvo/computers',listed),null);
  assert.deepEqual(plansOf(listed.json),expected);
  let found=false;
  for await (const frame of events.frames()) {
    if (plansOf(frame).length===2) { assert.deepEqual(plansOf(frame),expected); found=true; break; }
  }
  assert.ok(found);
});
