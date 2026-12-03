// OpenCode Go's current key, not a real account or provider endpoint.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import http from 'node:http';
import path from 'node:path';
import { copyFileSync, mkdirSync, readFileSync, symlinkSync } from 'node:fs';
import { bench, setEngineCredentials } from './bench.mjs';
import { boxBinary, until, write } from './adapter.mjs';

test('OpenCode Go reports an ended subscription in Accounts but has no rail circle', async t => {
  if (boxBinary().typescript) return t.skip('Rust reports the key’s subscription state.');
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
      : {usage:{rolling:{percent:22,resetsAt:new Date(Date.now()+3600000).toISOString()}}}));
  });
  await new Promise(resolve => maker.listen(0,'127.0.0.1',resolve));
  t.after(() => new Promise(resolve => { maker.close(resolve); maker.closeAllConnections(); }));
  const { computer } = await bench(t);
  const box = await computer('GoPlan', undefined, folder => ({
    CODEX_HOME:path.join(folder,'codex'), GROK_HOME:path.join(folder,'grok'),
    CLAUDE_CONFIG_DIR:path.join(folder,'claude'), KUVO_TEST_PATH_ONLY:'1',
    KUVO_TEST_PRICE_FEEDS:'off', KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'
  }));
  // Accounts asks the actual OpenCode server for its integration list. Launch
  // Node in its place and forward only to the local engine fixture.
  const pin = JSON.parse(readFileSync(new URL('../../box/src/shared/engine-pin.json', import.meta.url),'utf8'));
  const program = path.join(box.home,'engine',pin.version,process.platform === 'win32' ? 'opencode.exe' : 'opencode');
  mkdirSync(path.dirname(program),{recursive:true});
  if (process.platform === 'win32') copyFileSync(process.execPath,program);
  else symlinkSync(process.execPath,program);
  write(path.join(box.home,'workspace','serve'),`
const http = require('node:http');
const port = Number(process.argv[process.argv.indexOf('--port')+1]);
http.createServer((req,res) => {
  const upstream = http.request({hostname:'127.0.0.1',port:${box.engine.record.port},
    method:req.method,path:req.url,headers:req.headers}, reply => {
    res.writeHead(reply.statusCode,reply.headers);reply.pipe(res);
  });
  upstream.on('error',()=>res.writeHead(502).end());
  res.on('close',()=>upstream.destroy());
  req.pipe(upstream);
}).listen(port,'127.0.0.1');
`);
  const integration = {id:'opencode-go',name:'OpenCode Go',methods:[{type:'key'}],connections:[]};
  box.engine.integrations.push(integration);
  const key = value => {
    setEngineCredentials(box, value ? [{integrationID:'opencode-go',active:true,value:{type:'api',key:value}}] : []);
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

test('OpenCode Go ended entitlement supersedes an older reading kept from an offline computer', {timeout:90000}, async t => {
  if (boxBinary().typescript) return t.skip('Rust entitlement merge.');
  let ended = false, unreachable = false;
  const reset = new Date(Date.now()+3600000).toISOString();
  const maker = http.createServer((req,res) => {
    assert.equal(req.url,'/opencodeGo');
    assert.equal(req.headers.authorization,'Bearer fixture-go-shared');
    if (unreachable) {
      res.writeHead(500,{'Content-Type':'application/json'});
      res.end('{}');
      return;
    }
    res.writeHead(ended ? 403 : 200,{'Content-Type':'application/json'});
    res.end(JSON.stringify(ended
      ? {type:'error',error:{type:'EntitlementError',message:'No active subscription'}}
      : {usage:{rolling:{percent:22,resetsAt:reset}}}));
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
