// OpenCode Go's current key, not a real account or provider endpoint.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import http from 'node:http';
import path from 'node:path';
import { readFileSync } from 'node:fs';
import { DatabaseSync } from 'node:sqlite';
import { bench, setEngineCredentials } from './bench.mjs';
import { until, write } from './adapter.mjs';
import { openCodeDatabase, openCodeEnv, openCodeProgram } from './opencode-model.mjs';

const usageReply = (percent, reset, now=Date.now()) => ({
  usage: {
    rolling: {status:'ok',percent,resetsAt:reset},
    weekly: {status:'ok',percent:8,resetsAt:new Date(now+3*86400000).toISOString()},
    monthly: {status:'ok',percent:35,resetsAt:new Date(now+20*86400000).toISOString()},
  }
});

// The computer's own OpenCode, found on its PATH as Kuvo finds it (7db443940): a stand-in program,
// not an OpenCode binary or a sign-in. It answers the box's checks of its commands by itself; as a
// server, it keeps its sign-ins in its own database as OpenCode does (so Kuvo's one-time move can
// take them there) and forwards the rest to the local engine fixture. With `hold`, it asks that URL
// before each answer about the computer's own sign-ins, and answers once it's answered.
function installStandIn(box, { hold } = {}) {
  const root = path.dirname(box.env.HOME);
  write(openCodeProgram(root, box.home), `#!${process.execPath}
const http = require("node:http"), path = require("node:path"), os = require("node:os");
const args = process.argv.slice(2);
if (args.includes("--version")) { console.log("opencode v2.2.6"); process.exit(0); }
if (args.includes("--help")) { console.log(args[0] === "serve" ? "serve --hostname --port" : "api GET"); process.exit(0); }
const port = Number(args[args.indexOf("--port") + 1]);
const named = process.env.OPENCODE_DB || "opencode.db";
const checking = named === ":memory:";
const file = path.resolve(path.join(process.env.XDG_DATA_HOME || path.join(os.homedir(), ".local", "share"), "opencode"), named);
const own = !checking && !file.includes(path.sep + "opencode-migration" + path.sep);
const store = () => {
  const { DatabaseSync } = require("node:sqlite");
  require("node:fs").mkdirSync(path.dirname(file), { recursive: true });
  const db = new DatabaseSync(file);
  db.exec("PRAGMA busy_timeout=5000; CREATE TABLE IF NOT EXISTS credential(id TEXT PRIMARY KEY, integration_id TEXT, value TEXT, active INTEGER, time_created INTEGER, time_updated INTEGER)");
  return db;
};
const held = done => ${JSON.stringify(hold ?? null)} && own ? http.get(${JSON.stringify(hold ?? '')}, reply => { reply.resume(); reply.on("end", done); }).on("error", () => process.exit(1)) : done();
const schema = { paths: { "/api/experimental/session/import": { post: {} }, "/api/experimental/session/{sessionID}/export": { get: {} } } };
const json = (res, status, value) => res.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(value));
http.createServer((req, res) => {
  const at = new URL(req.url, "http://opencode").pathname;
  if (at === "/openapi.json") return json(res, 200, schema);
  if (checking && at === "/api/event") return res.writeHead(200, { "content-type": "text/event-stream" }).write('data: {"type":"server.connected","data":{}}\\n\\n');
  if (checking) return json(res, 200, { data: [] });
  if (at === "/api/credential" && req.method === "GET") return held(() => {
    const db = store();
    try { json(res, 200, { data: db.prepare("SELECT id, integration_id, value, active FROM credential").all()
      .map(row => ({ id: row.id, integrationID: row.integration_id, value: JSON.parse(row.value), active: row.active === 1 })) }); }
    finally { db.close(); }
  });
  if (at === "/api/credential" && req.method === "POST") {
    let body = "";
    req.on("data", chunk => { body += chunk; });
    return req.on("end", () => held(() => {
      const given = JSON.parse(body), db = store(), now = Date.now();
      try {
        // (The first sign-in of a provider is always made active, as OpenCode does.)
        const active = given.activate || !db.prepare("SELECT 1 FROM credential WHERE integration_id=? AND active=1").get(given.integrationID);
        db.prepare("INSERT INTO credential VALUES (?,?,?,?,?,?)").run(given.id, given.integrationID, JSON.stringify(given.value), active ? 1 : 0, now, now);
        json(res, 200, { data: { id: given.id, integrationID: given.integrationID, value: given.value, active } });
      } finally { db.close(); }
    }));
  }
  const upstream = http.request({ hostname: "127.0.0.1", port: ${box.engine.record.port},
    method: req.method, path: req.url, headers: req.headers }, reply => {
    res.writeHead(reply.statusCode, reply.headers);
    reply.pipe(res);
    res.on("close", () => reply.destroy());
  });
  upstream.on("error", () => res.destroy());
  req.pipe(upstream);
  res.on("close", () => upstream.destroy());
}).listen(port, "127.0.0.1");
`, { mode: 0o755 });
  // (Its update checks ask a registry that isn't there, not npm's.)
  Object.assign(box.env, openCodeEnv(root, box.env), { KUVO_TEST_NPM_REGISTRY: 'http://127.0.0.1:1' });
  return root;
}

test('OpenCode Go reports an ended subscription in Accounts but has no rail circle', async t => {
  let ended = false, badKey = false;
  let reads = 0;
  const maker = http.createServer((req, res) => {
    assert.equal(req.url, '/opencodeGo');
    assert.match(req.headers.authorization, /^Bearer fixture-go-(first|replacement)$/);
    reads++;
    if (badKey) {
      res.writeHead(401,{'Content-Type':'application/json'});
      res.end('{}');
      return;
    }
    res.writeHead(ended ? 403 : 200, {'Content-Type':'application/json'});
    res.end(JSON.stringify(ended
      ? {type:'error',error:{type:'EntitlementError',message:'No active subscription'}}
      : usageReply(22,new Date(Date.now()+3600000).toISOString())));
  });
  await new Promise(resolve => maker.listen(0,'127.0.0.1',resolve));
  t.after(() => new Promise(resolve => { maker.close(resolve); maker.closeAllConnections(); }));
  const { computer } = await bench(t);
  const box = await computer('GoPlan', undefined, folder => ({
    CODEX_HOME:path.join(folder,'codex'), GROK_HOME:path.join(folder,'grok'),
    CLAUDE_CONFIG_DIR:path.join(folder,'claude'), KUVO_TEST_PATH_ONLY:'1',
    KUVO_TEST_PRICE_FEEDS:'off', KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'
  }));
  // Accounts asks the actual OpenCode server for its integration list: the computer's own (7db443940).
  const root = installStandIn(box);
  const integration = {id:'opencode-go',name:'OpenCode Go',methods:[{type:'key'}],connections:[]};
  box.engine.integrations.push(integration);
  const key = value => {
    setEngineCredentials(box, value ? [{integrationID:'opencode-go',active:true,value:{type:'api',key:value}}] : [], openCodeDatabase(root, box.home));
    integration.connections = value ? [{id:'fixture-0',type:'credential',method:'key'}] : [];
  };
  key('fixture-go-first');
  const call = box.connect(await box.start().ready());
  const base = 'kuvo/agents/api/kuvo/limits';
  const refresh = async () => {
    assert.equal((await call('POST',base+'/refresh',{})).status,200);
    return until(async () => {
      const result = await call('GET',base);
      return !result.json.data.refreshPending && result.json.data;
    },'Go usage did not settle');
  };
  const account = async () => until(async () => {
    const result = await call('GET','kuvo/accounts/catalog');
    assert.equal(result.status,200,result.text);
    return result.json.engine.find(row => row.id === 'opencode-go');
  },'Go was not listed in Accounts');
  const go = data => data.accounts.find(row => row.provider === 'opencode-go');
  const circle = data => data.rail.some(item => item.key === 'opencode');

  const active = await refresh();
  assert.equal(go(active).windows[0].used,0.22);
  assert.ok(circle(active));
  assert.equal((await account()).state,'signedIn');

  ended = true;
  const expired = await refresh();
  assert.equal(go(expired)?.problem?.kind,'ended');
  assert.equal(expired.refreshFailed,false);
  assert.ok(!circle(expired));
  assert.equal(expired.rows.find(row => row.provider === 'opencode-go').ended,true);
  const row = await account();
  assert.deepEqual([row.state,row.line,row.section],['ended','Subscription ended','providers']);
  assert.ok(row.actions.some(action => action.id === 'disconnect'));

  ended = false;
  const sameKeyRenewal = await refresh();
  assert.ok(circle(sameKeyRenewal));
  assert.equal((await account()).state,'signedIn');
  ended = true;
  assert.equal(go(await refresh()).problem.kind,'ended');
  ended = false;
  await until(async () => (await account()).state === 'signedIn',
    'A renewed subscription must recover when Accounts is read, without manual refresh');
  ended = true;
  assert.equal(go(await refresh()).problem.kind,'ended');

  // A replacement key cannot inherit the old key's ended status, even before it is read.
  key('fixture-go-replacement');
  assert.equal((await account()).state,'signedIn');
  badKey = true;
  const bad = await refresh();
  assert.equal(go(bad).problem.kind,'failed','A bad key is not an ended subscription');
  assert.ok(!circle(bad));
  assert.equal((await account()).state,'signedIn');
  badKey = false;
  ended = false;
  const renewed = await refresh();
  assert.ok(circle(renewed));
  assert.equal((await account()).state,'signedIn');

  key(null);
  const before = reads;
  const noKey = await refresh();
  assert.equal(go(noKey),undefined);
  assert.ok(!circle(noKey));
  const empty = await account();
  assert.deepEqual([empty.state,empty.section],['signedOut','addProvider']);
  assert.equal(reads,before,'A missing key must not contact the maker');
});

// A computer updated from beta.60 has its Go key in Kuvo's old private OpenCode store, which the
// one-time move takes to the computer's own when OpenCode first starts there.
async function updatedComputer(t, name, { sessions = true } = {}) {
  const maker = http.createServer((req, res) => {
    assert.equal(req.url, '/opencodeGo');
    assert.equal(req.headers.authorization, 'Bearer fixture-go-kept');
    res.writeHead(200, {'Content-Type':'application/json'});
    res.end(JSON.stringify(usageReply(22,new Date(Date.now()+3600000).toISOString())));
  });
  // (Each answer about the computer's own sign-ins waits here while `holding`, until released.)
  const hold = { holding: true, waiting: [] };
  const holder = http.createServer((req, res) => { if (hold.holding) hold.waiting.push(res); else res.end(); });
  await Promise.all([maker, holder].map(server => new Promise(resolve => server.listen(0,'127.0.0.1',resolve))));
  t.after(() => Promise.all([maker, holder].map(server => new Promise(resolve => { server.close(resolve); server.closeAllConnections(); }))));
  const { computer } = await bench(t);
  const box = await computer(name, undefined, folder => ({
    CODEX_HOME:path.join(folder,'codex'), GROK_HOME:path.join(folder,'grok'),
    CLAUDE_CONFIG_DIR:path.join(folder,'claude'), KUVO_TEST_PATH_ONLY:'1',
    KUVO_TEST_PRICE_FEEDS:'off', KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'
  }));
  const root = installStandIn(box, { hold: 'http://127.0.0.1:'+holder.address().port+'/' });
  box.engine.integrations.push({id:'opencode-go',name:'OpenCode Go',methods:[{type:'key'}],connections:[{id:'fixture-0',type:'credential',method:'key'}]});
  setEngineCredentials(box, [{integrationID:'opencode-go',active:true,value:{type:'key',key:'fixture-go-kept'}}]);
  if (sessions) {
    const old = new DatabaseSync(path.join(box.home,'data','opencode','opencode.db'));
    try { old.exec('CREATE TABLE session_v2(id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT)'); } finally { old.close(); }
  }
  const call = box.connect(await box.start().ready());
  const base = 'kuvo/agents/api/kuvo/limits';
  // The plan's ring: one Go row, read, with its rail circle.
  const ring = async () => {
    assert.equal((await call('POST',base+'/refresh',{})).status,200);
    const data = await until(async () => {
      const result = await call('GET',base);
      return !result.json.data.refreshPending && result.json.data;
    },'Go usage did not settle');
    const rows = data.accounts.filter(row => row.provider === 'opencode-go');
    assert.equal(rows.length,1,JSON.stringify(rows));
    assert.equal(rows[0].windows[0].used,0.22);
    assert.ok(data.rail.some(item => item.key === 'opencode'));
  };
  const catalog = async () => {
    const result = await call('GET','kuvo/accounts/catalog');
    assert.equal(result.status,200,result.text);
    return result.json;
  };
  const record = () => { try { return JSON.parse(readFileSync(path.join(box.home,'data','opencode-native-migration.json'),'utf8')); } catch { return undefined; } };
  const release = () => { for (const res of hold.waiting.splice(0)) res.end(); };
  return { box, root, hold, ring, catalog, record, release };
}

test('a computer updated from beta.60 keeps its Go plan in Accounts and its ring before, during and after the move', {timeout:120000}, async t => {
  const updated = await updatedComputer(t, 'GoUpdated');
  // Before OpenCode has first started here: read from the old store.
  assert.equal(updated.record(), undefined);
  await updated.ring();
  // Accounts starts OpenCode, and with it the move, held at the computer's own sign-ins.
  await updated.catalog();
  await until(() => updated.hold.waiting.length > 0,'The move did not reach the computer\'s own sign-ins');
  assert.equal(updated.record()?.complete,false);
  await updated.ring();
  // (Stopped mid-move, the next start retires the move's servers by their program, which this
  // stand-in, a script, can't be checked as: that's proven with the real OpenCode, #5652.)
  // The move finishes: the key is in the computer's own store, once, and Accounts lists the plan.
  updated.hold.holding = false;
  updated.release();
  const listed = await until(async () => {
    const rows = (await updated.catalog()).engine?.filter(row => row.id === 'opencode-go') ?? [];
    return rows.length && rows;
  },'Go was not listed in Accounts after the move');
  assert.equal(listed.length,1);
  assert.equal(listed[0].state,'signedIn');
  assert.equal(updated.record()?.complete,true);
  const native = new DatabaseSync(openCodeDatabase(updated.root, updated.box.home),{readOnly:true});
  try {
    assert.deepEqual(native.prepare("SELECT integration_id, value, active FROM credential").all().map(row => ({...row})),
      [{integration_id:'opencode-go',value:JSON.stringify({type:'key',key:'fixture-go-kept'}),active:1}]);
  } finally { native.close(); }
  await updated.ring();
});

test('a computer updated from beta.60 whose move fails keeps reading its Go key from the old store', {timeout:90000}, async t => {
  // (Its old conversations can't be listed, so the move stops before taking anything.)
  const updated = await updatedComputer(t, 'GoStuck', { sessions: false });
  updated.hold.holding = false;
  await updated.ring();
  const down = await until(async () => {
    const answer = await updated.catalog();
    return answer.engineDown && answer;
  },'OpenCode was not said to be down');
  assert.deepEqual(down.engine,[]);
  assert.equal(updated.record()?.complete,false);
  await updated.ring();
});

test('OpenCode Go ended entitlement supersedes an older reading kept from an offline computer', {timeout:90000}, async t => {
  let ended = false, unreachable = false;
  const captured = Math.floor(Date.now()/1000)*1000;
  const reset = new Date(captured+3600000).toISOString();
  let rolling=22, rollingReset=reset;
  const maker = http.createServer((req,res) => {
    assert.equal(req.url,'/opencodeGo');
    assert.equal(req.headers.authorization,'Bearer fixture-go-shared');
    if (unreachable) {
      res.writeHead(500,{'Content-Type':'application/json'});
      res.end('{}');
      return;
    }
    res.writeHead(ended ? 403 : 200,{'Content-Type':'application/json','Date':new Date(captured).toUTCString()});
    res.end(JSON.stringify(ended
      ? {type:'error',error:{type:'EntitlementError',message:'No active subscription'}}
      : usageReply(rolling,rollingReset,captured)));
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer,leases} = await bench(t);
  const config = folder => ({
    CODEX_HOME:path.join(folder,'codex'),GROK_HOME:path.join(folder,'grok'),
    CLAUDE_CONFIG_DIR:path.join(folder,'claude'),KUVO_TEST_PATH_ONLY:'1',
    KUVO_TEST_PRICE_FEEDS:'off',KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'
  });
  const first = await computer('GoMini',undefined,config), second = await computer('GoLaptop',undefined,config);
  const sign = [{integrationID:'opencode-go',active:true,value:{type:'api',key:'fixture-go-shared'}}];
  setEngineCredentials(first,sign);
  const call = first.connect(await first.start().ready());
  const setup = await call('GET','kuvo/setup');
  const invite = await call('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'GoMini lease missing');
  const joined = await second.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  setEngineCredentials(second,sign);
  const remote = second.start(), remoteCall = second.connect(await remote.ready());
  const base = 'kuvo/agents/api/kuvo/limits';
  const read = async ask => (await ask('GET',base)).json.data;
  const refresh = async ask => {
    assert.equal((await ask('POST',base+'/refresh',{})).status,200);
    return until(async()=>{const data=await read(ask);return !data.refreshPending&&data;},'Go read did not settle');
  };
  await refresh(call);
  await refresh(remoteCall);
  await until(async()=>{
    const row=(await read(call)).rows.find(r=>r.provider==='opencode-go');
    return row?.boxes.length===2 && row.windows.some(w=>w.used===0.22);
  },'The second computer’s Go reading did not arrive');
  const sameKey=(await read(call)).rows.filter(r=>r.service==='opencode');
  assert.equal(sameKey.length,1,'The same API key is one row, not one per computer');
  assert.deepEqual(sameKey[0].windows.map(w=>[w.id,w.used]),[['rolling',.22],['weekly',.08],['monthly',.35]]);
  // The API's full-period zero-usage placeholder means no active session,
  // not a missing reset to fill from yesterday's reading on either computer.
  const session=async ask=>(await read(ask)).rows.find(r=>r.provider==='opencode-go')?.windows.find(w=>w.id==='rolling');
  rolling=0;rollingReset=new Date(captured+5*3600000).toISOString();
  await refresh(call);
  assert.deepEqual([(await session(call)).used,(await session(call)).resetsAt],[0,undefined]);
  await until(async()=>{const w=await session(remoteCall);return w?.used===0&&w.resetsAt===undefined;},'The old countdown remained on the other computer');
  rolling=12;rollingReset=new Date(captured+5*3600000-60000).toISOString();
  await refresh(remoteCall);
  assert.deepEqual([(await session(remoteCall)).used,(await session(remoteCall)).resetsAt],[.12,Date.parse(rollingReset)]);
  let latest;
  await until(async()=>{latest=await read(call);const w=latest.rows.find(r=>r.provider==='opencode-go')?.windows.find(w=>w.id==='rolling');return w?.used===.12&&w.resetsAt===Date.parse(rollingReset);},()=> 'The new rolling window did not replace the idle one: '+JSON.stringify(latest.rows.filter(r=>r.service==='opencode')));
  await remote.stop();
  ended = true;
  const expired = await refresh(call);
  assert.equal(expired.rows.find(r=>r.provider==='opencode-go')?.ended,true);
  assert.ok(!expired.rail.some(r=>r.key==='opencode'));
  unreachable = true;
  const failure = await refresh(call);
  assert.equal(failure.refreshFailed,true);
  assert.equal(failure.rows.find(r=>r.provider==='opencode-go')?.ended,true);
  assert.ok(!failure.rail.some(r=>r.key==='opencode'));
  unreachable = false;
  ended = false;
  const renewed = await refresh(call);
  assert.ok(renewed.rail.some(r=>r.key==='opencode'));
});

test('OpenCode Go reads the same Console account on two computers with independently renewed sign-ins', {timeout:90000}, async t => {
  const at = Date.now();
  const resets = [at+3600000, at+3*86400000, at+20*86400000];
  const times = resets.map(ms=>new Date(ms).toISOString());
  const usage = {rolling:{status:'ok',percent:12,resetsAt:times[0]},
    weekly:{status:'ok',percent:8,resetsAt:times[1]},
    monthly:{status:'rate-limited',percent:100,resetsAt:times[2]}};
  const seen = [];
  const maker = http.createServer((req,res) => {
    assert.match(req.headers.authorization,/^Bearer fixture-console-(first|second)$/);
    const status = req.url === '/opencodeGoStatus';
    const org=req.headers[status?'x-org-id':'x-opencode-org-id'];
    assert.ok(['fixture-org','fixture-other-org'].includes(org));
    assert.equal(req.url,status?'/opencodeGoStatus':'/opencodeGo');
    seen.push([req.url,req.headers.authorization,org]);
    res.writeHead(200,{'Content-Type':'application/json'});
    res.end(JSON.stringify(status?{product:org==='fixture-org'?'go-plus':'go-teams'}:{usage}));
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer,leases} = await bench(t);
  const config = folder => ({CODEX_HOME:path.join(folder,'codex'),GROK_HOME:path.join(folder,'grok'),
    CLAUDE_CONFIG_DIR:path.join(folder,'claude'),KUVO_TEST_PATH_ONLY:'1',
    KUVO_TEST_PRICE_FEEDS:'off',KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'});
  const first=await computer('ConsoleA',undefined,config), second=await computer('ConsoleB',undefined,config);
  const sign = (which,orgID='fixture-org')=>[{integrationID:'opencode',active:true,value:{type:'oauth',access:'fixture-console-'+which,
    expires:at+3600000,metadata:{accountID:'fixture-member',orgID,server:'https://opencode.ai/console'}}}];
  setEngineCredentials(first,sign('first'));
  const call=first.connect(await first.start().ready());
  const setup=await call('GET','kuvo/setup');
  const invite=await call('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'ConsoleA lease missing');
  const joined=await second.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  setEngineCredentials(second,sign('second'));
  const remoteCall=second.connect(await second.start().ready());
  const base='kuvo/agents/api/kuvo/limits';
  const refresh=async ask=>{
    assert.equal((await ask('POST',base+'/refresh',{})).status,200);
    return until(async()=>{const d=(await ask('GET',base)).json.data;return !d.refreshPending&&d;},'Console Go read did not settle');
  };
  const firstRead=await refresh(call);
  assert.equal(firstRead.rows.filter(row=>row.service==='opencode').length,1,'Console Go account is missing');
  await refresh(remoteCall);
  for (const ask of [call,remoteCall]) {
    const data=await until(async()=>{
      const d=(await ask('GET',base)).json.data;
      const rows=d.rows.filter(row=>row.service==='opencode');
      return rows.some(row=>row.boxes.length===2)&&d;
    },'The same Console account was not merged');
    const rows=data.rows.filter(row=>row.service==='opencode');
    assert.equal(rows.length,1);
    assert.equal(rows[0].plan,'Go Plus');
    assert.deepEqual(rows[0].windows.map(w=>[w.id,w.used,w.minutes,w.resetsAt]),
      [['rolling',.12,300,resets[0]],['weekly',.08,10080,resets[1]],['monthly',1,43200,resets[2]]]);
  }
  assert.ok(seen.some(([url])=>url==='/opencodeGoStatus'));
  assert.ok(seen.some(([url,auth])=>url==='/opencodeGo'&&auth==='Bearer fixture-console-second'));
  // An identical token can select another org; identical percentages and
  // dates must not be taken as proof these two subscriptions are one.
  setEngineCredentials(second,sign('second','fixture-other-org'));
  await refresh(remoteCall);
  for (const ask of [call,remoteCall]) {
    const rows=await until(async()=>{
      const d=(await ask('GET',base)).json.data;
      const rows=d.rows.filter(row=>row.service==='opencode');
      return rows.length===2&&rows.every(row=>row.boxes.length===1)&&rows;
    },'Two different workspaces were conflated');
    assert.deepEqual(rows.map(row=>row.plan).sort(),['Go Plus','Go Teams']);
  }
});

test('OpenCode Go rejects incomplete snapshots and keeps all three maker window meanings', async t => {
  const at=Date.now(), reset=new Date(at+3600000).toISOString();
  let body=usageReply(12,reset,at);
  delete body.usage.monthly.resetsAt;
  const maker=http.createServer((req,res)=>{
    assert.equal(req.url,'/opencodeGo');
    assert.equal(req.headers.authorization,'Bearer fixture-snapshot');
    res.writeHead(200,{'Content-Type':'application/json'});
    res.end(JSON.stringify(body));
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer}=await bench(t);
  const box=await computer('GoSnapshot',undefined,folder=>({CODEX_HOME:path.join(folder,'codex'),
    GROK_HOME:path.join(folder,'grok'),CLAUDE_CONFIG_DIR:path.join(folder,'claude'),KUVO_TEST_PATH_ONLY:'1',
    KUVO_TEST_PRICE_FEEDS:'off',KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  setEngineCredentials(box,[{integrationID:'opencode-go',active:true,value:{type:'key',key:'fixture-snapshot'}}]);
  const call=box.connect(await box.start().ready()), base='kuvo/agents/api/kuvo/limits';
  const refresh=async()=>{
    assert.equal((await call('POST',base+'/refresh',{})).status,200);
    return until(async()=>{const d=(await call('GET',base)).json.data;return !d.refreshPending&&d;},'Go usage did not settle');
  };
  const invalid=await refresh();
  assert.equal(invalid.refreshFailed,true);
  assert.equal(invalid.accounts.find(a=>a.provider==='opencode-go').problem.kind,'failed');
  assert.equal(invalid.rail.some(r=>r.key==='opencode'),false);
  body=usageReply(12,reset,at);
  body.usage.weekly.percent=-4;
  body.usage.monthly.percent=150;
  const valid=await refresh();
  assert.equal(valid.refreshFailed,false);
  assert.deepEqual(valid.accounts.find(a=>a.provider==='opencode-go').windows.map(w=>[w.id,w.used,w.resetsAt]),
    [['rolling',.12,at+3600000],['weekly',0,at+3*86400000],['monthly',1,at+20*86400000]]);
});
