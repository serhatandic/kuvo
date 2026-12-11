// Real plan routes, with a Grok ACP stand-in and the separate Cursor DashboardService.
import assert from 'node:assert/strict';
import path from 'node:path';
import { test } from 'node:test';
import { bench } from './bench.mjs';
import { until, write } from './adapter.mjs';

const isolated = folder => ({ CODEX_HOME: path.join(folder, 'codex'), GROK_HOME: path.join(folder, 'grok'), CLAUDE_CONFIG_DIR: path.join(folder, 'claude'), KUVO_TEST_PRICE_FEEDS: 'off', KUVO_TEST_PATH_ONLY: '1' });

test('a renewed X subscription restores Grok usage without restarting, independently of Cursor Grok Bot usage (Rust reader)',{timeout:30000},async t=>{
  const http=await import('node:http');
  const fs=await import('node:fs');
  const {openLine}=await import('./adapter.mjs');
  const now=Date.now(),end=now+7*86400000;
  const period={start:new Date(now).toISOString(),end:new Date(end).toISOString()};
  const token=['e30',Buffer.from(JSON.stringify({sub:'workos|fixture-x-subscriber',exp:Math.floor(now/1000)+3600})).toString('base64url'),'fixture'].join('.');
  const grokToken=['e30',Buffer.from(JSON.stringify({sub:'fixture-x-subscriber'})).toString('base64url'),'fixture'].join('.');
  let renewed=false;
  const heard=[];
  const provider=http.createServer((req,res)=>{
    heard.push(req.url);
    const replies={
      // The passive reader uses the maker's HTTP billing endpoint, not the CLI (325ec30242).
      '/grok':renewed?{subscription_tier:'x_premium_plus',config:{currentPeriod:period}}:{config:{isUnifiedBillingUser:true}},
      '/cursor/exchange':{accessToken:token},
      '/cursor/GetPlanInfo':{planInfo:{planName:'Plus'}},
      '/cursor/GetCurrentPeriodUsage':renewed?{enabled:true,billingCycleStart:now,billingCycleEnd:end,planUsage:{limit:100,totalPercentUsed:0,autoPercentUsed:0}}:{enabled:false},
      '/cursor/GetSandUsageStatus':{usagePercent:0,currentPeriodStart:period.start,nextResetTimestampUtc:period.end},
    };
    const body=replies[req.url];res.writeHead(body?200:404,{'Content-Type':'application/json'});res.end(JSON.stringify(body??{}));
  });
  await new Promise(resolve=>provider.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{provider.close(resolve);provider.closeAllConnections();}));
  const {computer}=await bench(t);
  const box=await computer('X subscriber',undefined,folder=>{
    const env=isolated(folder);
    const bin=path.join(folder,'bin');fs.mkdirSync(bin,{recursive:true});
    const program=String.raw`
const fs=require('node:fs'),path=require('node:path'),readline=require('node:readline');
readline.createInterface({input:process.stdin}).on('line',line=>{
  const request=JSON.parse(line);
  fs.appendFileSync(path.join(process.env.GROK_HOME,'heard.jsonl'),JSON.stringify(request)+'\n');
  const result=request.method==='_x.ai/billing'?JSON.parse(fs.readFileSync(path.join(process.env.GROK_HOME,'billing.json'),'utf8')):{protocolVersion:1};
  console.log(JSON.stringify({jsonrpc:'2.0',id:request.id,result}));
});
`;
    if(process.platform==='win32'){
      fs.writeFileSync(path.join(bin,'grok.cjs'),program);
      fs.writeFileSync(path.join(bin,'grok.cmd'),`@"${process.execPath}" "%~dp0grok.cjs" %*\r\n`);
    }else fs.writeFileSync(path.join(bin,'grok'),`#!${process.execPath}\n${program}`,{mode:0o755});
    write(path.join(env.GROK_HOME,'auth.json'),JSON.stringify({fixture:{key:grokToken}}));
    write(path.join(env.GROK_HOME,'billing.json'),JSON.stringify({config:{isUnifiedBillingUser:true}}));
    return {...env,PATH:[bin,process.platform==='win32'?path.join(process.env.SystemRoot,'System32'):'/usr/bin:/bin'].join(path.delimiter),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+provider.address().port+'/'};
  });
  write(path.join(box.home,'agents','cursor','auth.json'),JSON.stringify({apiKey:'fixture-x-subscriber-cursor'}));
  const resident=box.start();
  const listener=await resident.ready(),call=box.connect(listener);
  const base='kuvo/agents/api/kuvo/limits';
  const read=async()=>{const answer=await call('GET',base);assert.equal(answer.status,200,answer.text);return answer.json.data;};
  const line=await openLine(listener,'',base+'/events',{},15000);t.after(()=>line.close());
  // Subscribing to live limits starts a passive refresh. The account roster alone isn't a reading.
  const expired=await until(async()=>{const d=await read();return !d.refreshPending&&d.accounts.some(a=>a.provider==='cursor'&&a.checked)&&d;},'Passive plan readings did not settle');
  const accounts=d=>Object.fromEntries(d.accounts.map(a=>[a.provider,a]));
  await t.test('a first passive read discovers the ended plans',()=>{
    assert.equal(accounts(expired)['grok-cli']?.problem?.kind,'ended','The first passive read must find the ended Grok plan');
    assert.equal(accounts(expired).cursor.problem.kind,'ended');
    assert.deepEqual(expired.rail,[]);
    assert.equal(heard.filter(url=>url==='/grok').length,1);
    assert.equal(fs.existsSync(path.join(box.env.GROK_HOME,'heard.jsonl')),false,'A passive reading launched Grok');
  });
  // A renewed subscription retains the same sign-ins. Grok's protobuf billing answer leaves
  // the default numeric zero out, while Cursor reports its own dashboard percentages explicitly.
  renewed=true;
  write(path.join(box.env.GROK_HOME,'billing.json'),JSON.stringify({subscription_tier:'x_premium_plus',config:{currentPeriod:period}}));
  assert.equal((await call('POST',base+'/refresh',{})).status,200);
  const active=await until(async()=>{const d=await read();return !d.refreshPending&&d;},'Renewed plan readings did not settle');
  await t.test('a renewed paid tier with default zero restores both circles',()=>{
    const paid=accounts(active);
    assert.equal(paid['grok-cli'].plan,'X Premium+');
    const native=fs.readFileSync(path.join(box.env.GROK_HOME,'heard.jsonl'),'utf8').trim().split('\n').map(JSON.parse);
    assert.ok(native.some(request=>request.method==='_x.ai/billing'),'The manual refresh did not ask Grok itself');
    assert.equal(paid['grok-cli'].problem,undefined);
    assert.deepEqual(paid['grok-cli'].windows.map(w=>[w.id,w.used,w.resetsAt]),[['weekly',0,end]]);
    assert.notEqual(paid['grok-cli'].identity,paid.cursor.identity,'The two providers name their accounts independently');
    assert.deepEqual(paid.cursor.windows.map(w=>[w.id,w.used,w.resetsAt]),[['total',0,end],['auto',0,end],['grok_bot',0,end]]);
    assert.deepEqual(active.rail.map(r=>r.key).sort(),['cursor','grok']);
    assert.equal(active.rows.find(r=>r.service==='grok').rings.long.used,0);
    assert.equal(active.rows.find(r=>r.service==='cursor').rings.long.used,0);
  });
});
