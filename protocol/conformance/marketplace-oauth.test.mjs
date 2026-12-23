// Genuine residents and authenticated immediate peer mail; the provider and
// relay are stand-ins. Only a fixture-feature box in an isolated home trusts
// the localhost provider's public test CA; no real provider is contacted.
import assert from "node:assert/strict";
import test from "node:test";
import fs from "node:fs";
import path from "node:path";
import { until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { oauth, tokenFixture } from "./marketplace-provider.mjs";

const header = { "x-kuvo-from": "app" };
const base = "kuvo/marketplace/apps";
const fixture = { KUVO_TEST_MARKETPLACE_TLS: "1" };

async function joined(t, names) {
  const {computer, leases, relay} = await bench(t, {presenceEvents:true});
  const boxes = [];
  for (const name of names) {
    const box = await computer(name, undefined, () => fixture);
    write(path.join(box.home,"box/opencode.json"), "{}");
    boxes.push(box);
  }
  const start = async box => {
    const proc = box.start();
    const call = box.connect(await proc.ready());
    return {box,proc,call};
  };
  const main = await start(boxes[0]);
  const setup = (await main.call("GET","kuvo/setup",undefined,header)).json;
  const members = [];
  for (const box of boxes.slice(1)) {
    const invite = await main.call("POST","kuvo/computers/add/code",{},header);
    assert.equal(invite.status,201,invite.text);
    await until(() => leases.leaseFor(setup.setup), "The main didn't get its lease.");
    const join = await box.join(invite.json.code);
    assert.equal(join.code,0,join.log);
    members.push(await start(box));
  }
  await until(async () => {
    const answer = await main.call("GET","kuvo/marketplace",undefined,header);
    return answer.json?.computers?.length === names.length && answer.json.computers.every(c => c.available);
  }, "Computers didn't see each other.");
  const all = [main,...members];
  all.relay = relay;
  return all;
}

async function add(main, provider) {
  const answer = await main.call("POST",base+"/custom",{
    title:"Example",url:provider.url,auth:"oauth",
  },header);
  assert.equal(answer.status,200,answer.text);
  const route = base+"/example";
  const connections = await until(async () => {
    const answer = await main.call("GET",route+"/connections",undefined,header);
    return answer.status === 200 && answer.json.computers.every(c => c.state === "not-signed-in") && answer.json.computers;
  }, "Integration didn't reach every computer.");
  return {route, connections};
}

const enabled = process.env.KUVO_TEST_MARKETPLACE_TLS === "1";

test("the browser here signs in only the other computer, including denial and pasting the return", {
  skip: !enabled, timeout: 150000,
}, async t => {
  const provider = await oauth(t);
  const [a,b] = await joined(t, ["Studio","Desk"]);
  const {route,connections} = await add(a,provider);
  const desk = connections.find(c => c.name === "Desk").key;
  const post = (action, body) => a.call("POST",route+"/"+action,body,header);
  const local = await a.call("POST",route+"/connect",{},header);
  assert.equal(local.status,202,local.text);
  const localRedirect = new URL(local.json.opens).searchParams.get("redirect_uri");
  assert.equal((await post("cancel", {attempt:local.json.attempt})).status,200);

  let flow = await post("sign-in",{computer:desk});
  assert.equal(flow.status,200,flow.text);
  assert.equal(new URL(flow.json.opens).searchParams.get("redirect_uri"),localRedirect);
  const running = await a.call("GET",route+"/connections",undefined,header);
  assert.equal(running.json.computers.find(c => c.key === desk).state,"signing-in");
  const runningCard = await a.call("GET",route,undefined,header);
  assert.equal(runningCard.json.signIns.find(c => c.computer === desk).state,"signing-in");
  provider.refuse(true);
  const denied = await provider.browser(flow.json.opens);
  assert.equal(denied.status,302);
  assert.equal((await provider.browser(denied.location)).status,400);
  const rejected = await a.call("GET",route+"/connections",undefined,header);
  const row = rejected.json.computers.find(c => c.key === desk);
  assert.equal(row.state,"refused");
  assert.equal(row.problem,"The service denied access.");
  assert.equal(provider.issued.length,0);
  const rejectedCard = await a.call("GET",route,undefined,header);
  assert.equal(rejectedCard.json.signIns.find(c => c.computer === desk).state,"refused");
  // Reopening a settings sheet or restarting the target must not erase the refusal.
  await b.proc.stop();
  b.proc = b.box.start();
  b.call = b.box.connect(await b.proc.ready());
  await until(async () => {
    const answer = await a.call("GET",route+"/connections",undefined,header);
    return answer.json?.computers?.find(c => c.key === desk)?.problem === "The service denied access.";
  }, "The refusal did not survive Desk's restart.");

  provider.refuse(false);
  flow = await post("try-again",{computer:desk});
  assert.equal(flow.status,200,flow.text);
  // A display name change during OAuth must not invalidate the grant's identity.
  assert.equal((await post("rename",{name:"Example renamed"})).status,200);
  await until(async () => (await b.call("GET",route,undefined,header)).json?.name === "Example renamed",
    "The rename did not reach Desk.");
  const page = await provider.browser(flow.json.opens);
  assert.equal(page.status,302);
  const finished = await provider.browser(page.location);
  assert.equal(finished.status,200);
  assert.equal(provider.issued.length,1);
  assert.equal((await a.call("GET",route,undefined,header)).json.connection,"sign-in");
  assert.equal((await b.call("GET",route,undefined,header)).json.connection,"ready");
  const repeat = await provider.browser(page.location);
  assert.equal(repeat.status,200);
  assert.equal(provider.issued.length,1,"a browser reload must not exchange the code again");

  assert.equal((await post("sign-out",{computer:desk})).status,200);
  assert.equal((await b.call("GET",route,undefined,header)).json.connection,"sign-in");
  flow = await post("sign-in",{computer:desk});
  assert.equal(flow.status,200,flow.text);
  const fallback = await provider.browser(flow.json.opens);
  // Do not navigate to the returned address; paste it on the originating computer.
  const paste = await post("finish",{attempt:flow.json.attempt,address:fallback.location});
  assert.equal(paste.status,200,paste.text);
  assert.equal((await b.call("GET",route,undefined,header)).json.connection,"ready");
  assert.equal((await a.call("GET",route,undefined,header)).json.connection,"sign-in");
  assert.equal(provider.issued.length,2);
});

test("sign in on all walks one at a time and skips a computer that is away", {
  skip: !enabled, timeout: 170000,
}, async t => {
  const provider = await oauth(t);
  const [a,b,c] = await joined(t, ["Studio","Desk","Lab"]);
  const {route,connections} = await add(a,provider);
  const key = name => connections.find(c => c.name === name).key;
  await c.proc.stop();
  await until(async () => {
    const answer = await a.call("GET",route+"/connections",undefined,header);
    return answer.json?.computers?.some(c => c.key === key("Lab") && c.state === "away");
  }, "Lab didn't become away.", 90000);
  const all = body => a.call("POST",route+"/sign-in-all",body,header);
  let flow = await all({action:"start"});
  assert.equal(flow.status,200,flow.text);
  assert.equal(flow.json.current.computer,key("Studio"));
  assert.equal(provider.issued.length,0);
  const attempt = flow.json.attempt;
  const waiting = await all({action:"next",attempt,computer:key("Studio")});
  assert.deepEqual(waiting.json,flow.json);
  let page = await provider.browser(flow.json.current.signIn.opens);
  assert.equal((await provider.browser(page.location)).status,200);
  flow = await all({action:"next",attempt,computer:key("Studio")});
  assert.equal(flow.status,200,flow.text);
  assert.equal(flow.json.current?.computer,key("Desk"),flow.text);
  assert.equal(flow.json.current.callbackComputer,key("Studio"));
  assert.equal(flow.json.computers.find(c => c.key === key("Desk")).state,"signing-in");
  assert.equal(provider.issued.length,1);
  page = await provider.browser(flow.json.current.signIn.opens);
  assert.equal((await provider.browser(page.location)).status,200);
  flow = await all({action:"next",attempt,computer:key("Desk")});
  assert.equal(flow.status,200,flow.text);
  assert.equal(flow.json.state,"finished");
  assert.equal(flow.json.current,undefined);
  assert.equal(flow.json.computers.find(c => c.key === key("Lab")).state,"away");
  assert.equal(provider.issued.length,2);
  assert.equal((await b.call("GET",route,undefined,header)).json.connection,"ready");
});

// A token pasted once (#5571): checked with the service first, so a refused one is kept and sent
// nowhere; a good one is kept on the two other computers, each checking it for itself, over the
// vault's sealed copy lane, never in plain text in the relay's mail, any output or any file.
test("a token entered once is checked, then kept on two other computers, never in plain text", {
  skip: !enabled, timeout: 170000,
}, async t => {
  const provider = await oauth(t);
  const boxes = await joined(t, ["Studio","Desk","Lab"]);
  const [a,b,c] = boxes;
  const added = await a.call("POST",base+"/custom",{title:"Token example",url:provider.tokenUrl,auth:"token"},header);
  assert.equal(added.status,200,added.text);
  const route = base+"/token-example";
  const ready = await until(async () => {
    const r = await a.call("GET",route,undefined,header);
    return r.status === 200 && r.json.signIns?.length === 3 && r.json.signIns.every(s => s.pick?.enabled) && r;
  }, "The token integration didn't reach the other computers.", 30000);
  const others = ready.json.signIns.filter(s => !s.here).map(s => s.computer);
  const connection = async box => (await box.call("GET",route,undefined,header)).json.connection;
  // Refused by the service: said, and kept on no computer.
  const wrong = "wrong-token-fixture-5571-only-for-this-test";
  const refused = await a.call("POST",route+"/save-token",{token:wrong,computers:others},header);
  assert.equal(refused.status,422,refused.text);
  assert.equal(refused.json.message,"Token example refused this token.");
  for (const box of [a,b,c]) assert.equal(await connection(box),"sign-in");
  // Taken: checked here (initialize, then tools/list), then on Desk and on Lab, each for itself.
  const delivered = boxes.relay.delivered.length;
  const saved = await a.call("POST",route+"/save-token",{token:tokenFixture,computers:others},header);
  assert.equal(saved.status,200,saved.text);
  assert.deepEqual(saved.json.computers.map(r => [r.name,r.state]).sort(),[["Desk","signed-in"],["Lab","signed-in"]]);
  assert.equal(provider.tokenCalls.filter(method => method === "tools/list").length,3);
  assert.equal(await connection(b),"ready");
  assert.equal(await connection(c),"ready");
  assert.equal(await connection(a),"sign-in","Studio's own isn't touched");
  // The Vault on every computer lists each computer's token, its value hidden, managed in
  // Integrations (#5638); Sign Out there takes its row away everywhere. A row opens its own sheet
  // there, with nothing to change: only the app on the computer that keeps the token has its value
  // to read, and the page itself never has it.
  const vaultTokens = async box => {
    const page = await box.call("GET","kuvo/settings/vault",undefined,header);
    assert.equal(page.status,200,page.text);
    // One folded line, the Items card's last (#5656, #5799), its count in its title.
    const items = page.json.groups.find(g => g.id === "items")?.rows ?? [];
    const list = items.find(r => r.id === "integration-tokens");
    if (!list) return [];
    assert.equal(items.at(-1),list);
    assert.match(list.title,/^\d+ integration tokens?$/);
    assert.equal(list.folded,true);
    assert.ok(!page.text.includes(tokenFixture),"the page has a token");
    return list.items.map(r => {
      assert.deepEqual(r.actions.map(action => action.id),["show"],"nothing to change it in the Vault");
      const [field,...more] = r.actions[0].form.fields;
      assert.deepEqual(more,[]);
      assert.ok(field.can.why && field.value === undefined,"nothing to change in its sheet");
      const here = r.line.startsWith(["Studio","Desk","Lab"][boxes.indexOf(box)] + " · ");
      assert.equal(!!field.shows,here,`${r.line}: its value is only for the app on the computer that keeps it`);
      return [r.title,r.line,r.kind,r.integration,r.badge?.words];
    }).sort();
  };
  const row = name => ["Token example",`${name} · Token ••••••••`,"open","token-example","Managed in Integrations"];
  for (const box of [a,b,c]) assert.deepEqual(await vaultTokens(box),[row("Desk"),row("Lab")]);
  const lab = ready.json.signIns.find(s => s.name === "Lab").computer;
  const out = await a.call("POST",route+"/sign-out",{computer:lab},header);
  assert.equal(out.status,200,out.text);
  for (const box of [a,b,c]) assert.deepEqual(await vaultTokens(box),[row("Desk")]);
  const forms = secret => [Buffer.from(secret),Buffer.from(Buffer.from(secret).toString("base64url")),Buffer.from(Buffer.from(secret).toString("base64"))];
  const plain = [...forms(tokenFixture),...forms(wrong)];
  assert.ok(boxes.relay.delivered.length > delivered,"the copies went through the relay");
  for (const {payload} of boxes.relay.delivered) {
    assert.ok(!plain.some(form => payload.includes(form)),"the relay carried a token in plain text");
  }
  for (const {box,proc} of boxes) {
    assert.ok(!plain.some(form => Buffer.from(proc.log()).includes(form)),`${box.home}: its output has a token`);
  }
  const files = folder => fs.readdirSync(folder,{withFileTypes:true}).flatMap(entry => {
    const full = path.join(folder,entry.name);
    return entry.isDirectory() ? files(full) : entry.isFile() ? [full] : [];
  });
  // (The boxes are running: a short-lived lock file may be gone by the time it's read.)
  const read = file => { try { return fs.readFileSync(file); } catch (error) { if (error.code === "ENOENT") return Buffer.alloc(0); throw error; } };
  for (const {box} of boxes) {
    for (const file of files(box.home)) {
      const bytes = read(file);
      assert.ok(!plain.some(form => bytes.includes(form)),`${file} has a token in plain text`);
    }
  }
});

// GitHub's recorded challenge and metadata have no dynamic registration (2026-12-04).
// Only the origins and MCP path differ from the public responses. The fake token
// is only in the disposable process environment, never shared in the definition.
test("a provider without dynamic registration asks for a key; the header then works", {
  skip: !enabled, timeout: 30000,
}, async t => {
  const provider = await oauth(t);
  const {computer} = await bench(t);
  const box = await computer("Discovery", undefined, () => ({
    ...fixture, KUVO_TEST_MCP_TOKEN:"fixture-personal-access-token",
  }));
  const call = box.connect(await box.start().ready());
  const body = {input:new URL("/github-mcp/",provider.url).href, title:"GitHub fixture", check:false, codemode:true};
  const needs = await call("POST",base+"/custom",body,header);
  assert.equal(needs.status,400,needs.text);
  assert.match(needs.json.message,/GitHub fixture needs a key instead of a sign-in.*Authorization header under Advanced/);
  assert.equal((await call("GET",base+"/github-fixture",undefined,header)).status,404);
  const added = await call("POST",base+"/custom",{
    ...body,headers:{Authorization:"Bearer {env:KUVO_TEST_MCP_TOKEN}"},
  },header);
  assert.equal(added.status,200,added.text);
  assert.equal(added.json.signIn,undefined);
  assert.equal(added.json.signInError,undefined);
  const entries = JSON.parse(fs.readFileSync(path.join(box.home,"box/marketplace/mcp-tools-v1.json"),"utf8"));
  const projected = entries["marketplace-github-fixture"];
  assert.ok(projected, "the added integration is available to agents here");
  const answer = await fetch(projected.url, {
    method:"POST", headers:{...projected.headers,"content-type":"application/json","accept":"application/json, text/event-stream"},
    body:JSON.stringify({jsonrpc:"2.0",id:1,method:"initialize",params:{protocolVersion:"2025-06-18",capabilities:{},clientInfo:{name:"fixture",version:"1"}}}),
  });
  assert.equal(answer.status,200);
  assert.equal((await answer.json()).result.serverInfo.name,"GitHub fixture");
});

// Cloudflare's actual empty 401 plus path-specific metadata (2026-12-04).
// This uses the real resident Add route, unlike a direct probe of the provider;
// only the host and first failed TCP connection are fixtures.
test("a captured Cloudflare challenge starts sign-in after a failed connection", {
  skip: !enabled, timeout: 30000,
}, async t => {
  const provider = await oauth(t, {cloudflareRecording:true});
  const {computer} = await bench(t);
  const box = await computer("Discovery", undefined, () => fixture);
  const call = box.connect(await box.start().ready());
  const added = await call("POST",base+"/custom",{
    input:provider.url,title:"mcp.cloudflare.com",check:false,codemode:true,
  },header);
  assert.equal(added.status,200,added.text);
  const page = new URL(added.json.signIn.opens);
  assert.equal(page.pathname,"/authorize");
  assert.equal(page.searchParams.get("scope"),"user:read account:read");
  assert.equal(page.searchParams.get("resource"),provider.url);
  assert.equal(page.searchParams.get("code_challenge_method"),"S256");
  assert.equal(provider.initializers,1,"the Add route reuses the challenge");
});
