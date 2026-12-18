// Account mutations through each real resident binary, with isolated homes and
// no vendor process. The Rust binary is built with agent-runtime-fixture.
import assert from "node:assert/strict";
import { existsSync, mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { readJSON, request, until, write } from "./adapter.mjs";
import { withAgentFixture } from "./agent-fixture.mjs";

const accounts = "kuvo/agents/api/kuvo/accounts";
const headers = { "x-kuvo-from": "app" };

test("agent accounts open a legacy index and keep the original account when another is removed",
  { timeout: 60000 }, t => {
    const original = { kind: "codex", id: "saved", label: "Earlier" };
    const another = { kind: "codex", id: "other", label: "Another" };
    return withAgentFixture(t, home => {
      const index = path.join(home, "agents", "accounts.json");
      for (const { id } of [original, another]) {
        const folder = path.join(home, "agents", "codex", "accounts", id);
        mkdirSync(folder, { recursive: true });
        write(path.join(folder, "fixture"), "keep this");
      }
      write(index, JSON.stringify([original, another]));
    }, async (listener, home) => {
      const index = path.join(home, "agents", "accounts.json");
      const earlier = path.join(home, "agents", "codex", "accounts", "saved");
      const log = [];
      async function ask(method, route, body, normalize = value => value) {
        const answer = await request(listener, method, route, body, headers);
        log.push({ status: answer.status, value: normalize(answer.json) });
        return answer;
      }
      const create = await ask("POST", accounts, { provider: "codex-cli@saved", label: " Work " },
        value => ({ data: { providerID: value?.data?.providerID?.replace(/@[a-f\d]{8}$/, "@<new>") } }));
      assert.equal(create.status, 200, create.text);
      assert.match(create.json.data.providerID, /^codex-cli@[a-f\d]{8}$/);
      const id = create.json.data.providerID.split("@")[1];
      const folder = path.join(home, "agents", "codex", "accounts", id);
      // (An account being added waits for its sign-in in a folder of its own: the index gets it
      // only once that sign-in is accepted, and isn't written before, #271.)
      assert.equal(readFileSync(path.join(folder, ".pending-sign-in"), "utf8"), `codex-cli@${id}`);
      assert.deepEqual(readJSON(index), [original, another]);
      const rename = await ask("PATCH", `${accounts}/codex-cli%40saved`, { label: " New label " });
      assert.deepEqual([rename.status, rename.json], [200, {}]);
      const remove = await ask("DELETE", `${accounts}/codex-cli%40${id}`);
      assert.deepEqual([remove.status, remove.json], [200, {}]);
      assert.equal(existsSync(folder), false);
      // (A saved account removed from the legacy index: only its own folder goes.)
      const removeSaved = await ask("DELETE", `${accounts}/codex-cli%40other`);
      assert.deepEqual([removeSaved.status, removeSaved.json], [200, {}]);
      assert.equal(existsSync(path.join(home, "agents", "codex", "accounts", "other")), false);
      assert.ok(existsSync(path.join(earlier, "fixture")));
      const kept = readJSON(index);
      assert.deepEqual(kept, [{ formatVersion: 1 }, { ...original, label: "New label" }]);
      log.push({ index: kept, accountRemoved: true, originalFolderRetained: true });
      if (process.env.KUVO_CONFORMANCE_ACCOUNTS_TRANSCRIPT) {
        write(process.env.KUVO_CONFORMANCE_ACCOUNTS_TRANSCRIPT, JSON.stringify(log, null, 2) + "\n", { flag: "wx" });
      }
    });
  });

// An agent's own account removes the agent from the computer (#993).
test("deleting an agent's own account removes the agent from the computer",
  { timeout: 60000 }, t => withAgentFixture(t, () => {}, async (listener, home) => {
    const reply = await request(listener, "DELETE", `${accounts}/codex-cli`, undefined, headers);
    assert.deepEqual([reply.status, reply.json], [200, {}], reply.text);
    assert.deepEqual(readJSON(path.join(home, "agents", "removed.json")).agents, ["codex"]);
  }));

test("old model lists are ignored and their retired routes are not found", t=>withAgentFixture(t,home=>{
  write(path.join(home,"agents/auto.json"),JSON.stringify({lists:[{id:"auto",name:"Saved",entries:[{providerID:"codex-cli","modelID":"gpt"},null]}],limits:[]}));
},async(listener,home)=>{
  const file=path.join(home,"agents/auto.json"),kept=readFileSync(file,"utf8");
  const shown=await request(listener,"GET","kuvo/settings",undefined,headers);
  assert.equal(shown.status,200,shown.text);
  assert.ok(!shown.json.sections.some(section=>section.id==="custom-auto"));
  const accountsReply=await request(listener,"GET","kuvo/agents/api/integration",undefined,headers);
  assert.equal(accountsReply.status,200,accountsReply.text);
  const offered=await request(listener,"GET","kuvo/models/offered",undefined,headers);
  assert.equal(offered.status,200,offered.text);
  assert.ok(offered.json.models.every(model=>model.providerID!=="auto"));
  for (const [method,route] of [["GET","kuvo/settings/custom-auto"],["GET","kuvo/agents/api/kuvo/auto"],["DELETE","kuvo/agents/api/kuvo/auto/limits"]]) {
    const reply=await request(listener,method,route,undefined,headers);
    assert.equal(reply.status,404,reply.text);
    assert.equal(typeof reply.json.message,"string",reply.text);
  }
  assert.equal(readFileSync(file,"utf8"),kept);
}));

test("adding a managed account refuses a malformed account index", t=>withAgentFixture(t,()=>{},async(listener,home)=>{
  const file=path.join(home,"agents/accounts.json"),kept=JSON.stringify([{formatVersion:1},{kind:"codex",id:"saved"},{kind:"codex"}]);
  write(file,kept);
  const reply=await request(listener,"POST","kuvo/agents/api/kuvo/accounts",{provider:"codex-cli",label:"Work"},headers);
  assert.ok(reply.status>=400,reply.text);
  assert.equal(readFileSync(file,"utf8"),kept);
}));

test("a damaged added-account index leaves default accounts available without editing the file",t=>withAgentFixture(t,home=>{
  write(path.join(home,"agents/accounts.json"),'{"unreadable":true}');
},async(listener,home)=>{
  const listed=await request(listener,"GET","kuvo/agents/api/integration",undefined,headers);
  assert.equal(listed.status,200,listed.text);
  assert.ok(listed.json.data.some(row=>row.id==="codex-cli"||row.providerID==="codex-cli"),listed.text);
  const denied=await request(listener,"POST",accounts,{provider:"codex-cli",label:"Another"},headers);
  assert.ok(denied.status>=400,denied.text);
  assert.equal(readFileSync(path.join(home,"agents/accounts.json"),"utf8"),'{"unreadable":true}');
}));

// Two sign-ins on the same plan are distinguished by the login, even when the
// screen already names their agent. Only Claude Code and its maker are stand-ins.
test("two accounts of one agent offer short names that keep their logins", { timeout: 60000 }, async t => {
  const { scriptedClaude } = await import("./claude.mjs");
  const http = await import("node:http");
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  const org = "00000000-0000-4000-8000-000000000001";
  const accounts = [
    ["claude-code", claude.env.CLAUDE_CONFIG_DIR ??= path.join(claude.env.HOME, "claude-config"), "sam"],
    ["claude-code@second", path.join(claude.home, "agents", "claude", "accounts", "second"), "lee"],
  ];
  const maker = http.createServer((req, res) => {
    const who = req.headers.authorization?.replace("Bearer fixture-token-", "");
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ account: { uuid: `fixture-${who}` }, organization: { uuid: org, organization_type: "claude_max", rate_limit_tier: "default_claude_max_20x" } }));
  });
  await new Promise(resolve => maker.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => { maker.close(resolve); maker.closeAllConnections(); }));
  claude.env.KUVO_TEST_USAGE_BASE = `http://127.0.0.1:${maker.address().port}/`;
  write(path.join(claude.home, "agents", "accounts.json"), JSON.stringify([{ formatVersion: 1 }, { kind: "claude", id: "second" }]));
  for (const [_, folder, who] of accounts) {
    write(path.join(folder, ".claude.json"), JSON.stringify({ oauthAccount: { accountUuid: `fixture-${who}`, organizationUuid: org, emailAddress: `${who}@example.test` } }));
    write(path.join(folder, ".credentials.json"), JSON.stringify({ claudeAiOauth: { accessToken: `fixture-token-${who}`, expiresAt: Date.now() + 3600000 } }));
    const resets_at = new Date(Date.now() + 7200000).toISOString();
    write(path.join(folder, "claude-usage.json"), JSON.stringify({ subscription_type: "max", rate_limits_available: true, rate_limits: { five_hour: { utilization: 23, resets_at }, seven_day: { utilization: 19, resets_at } } }));
  }
  const listener = await claude.start();
  const ask = async (method, route, body) => {
    const reply = await request(listener, method, route, body, headers, 45000);
    assert.equal(reply.status, 200, reply.text);
    return reply.json;
  };
  const limits = "kuvo/agents/api/kuvo/limits";
  await ask("POST", limits + "/refresh", {});
  const usage = await until(async () => {
    const { data } = await ask("GET", limits);
    return !data.refreshPending && data.rows.filter(row => row.provider.startsWith("claude-code")).length === 2 && data;
  }, "both account readings settled");
  const offered = await ask("GET", "kuvo/models/offered");
  const integrations = await ask("GET", "kuvo/agents/api/integration?deferVersions=1");
  const checked = await ask("GET", "kuvo/agents/api/integration");
  const passive = await ask("GET", "kuvo/agents/api/integration?passive=1");
  const catalog = await ask("GET", "kuvo/accounts/catalog?layout=rows&deferVersions=1");
  const settings = await ask("GET", "kuvo/settings/accounts");
  const found = await ask("GET", "kuvo/accounts/found");
  for (const [id, _, who] of accounts) {
    const short = `Ultra · ${who}@example.test`;
    const full = `Claude Code · ${short}`;
    const row = usage.rows.find(row => row.provider === id);
    assert.equal(row.title, full);
    assert.equal(row.card.name, short);
    assert.equal(row.shortName, short);
    const account = offered.providers.find(provider => provider.id === id).account;
    assert.equal(account.agentName, "Claude Code");
    assert.equal(account.name, full);
    assert.equal(account.shortName, short);
    assert.equal(account.plan, "Ultra");
    const single = await ask("GET", `kuvo/agents/api/integration/${encodeURIComponent(id)}`);
    for (const entry of [integrations, checked, passive]) {
      const metadata = entry.data.find(row => row.id === id).metadata;
      assert.equal(metadata.accountName, full);
      assert.equal(metadata.accountShortName, short);
    }
    assert.equal(single.data.metadata.accountShortName, short);
    const listed = catalog.agents.find(row => row.id === id);
    assert.equal(listed.metadata.accountName, full);
    assert.equal(listed.metadata.accountShortName, short);
    assert.equal(listed.line, short);
    assert.equal(found.agents.find(row => row.id === id).name, full);
    assert.equal(found.agents.find(row => row.id === id).shortName, short);
    const setting = settings.groups.flatMap(group => group.rows).find(row => row.id === `account-agents-${id}`);
    assert.equal(setting.title, `${who}@example.test`);
    assert.equal(setting.line, "");
    assert.equal(setting.value.glyph, "person");
    assert.equal(setting.value.chip, "Ultra plan");
  }
});
