// Real plan routes, with a stand-in of Grok Build's (Cursor's) DashboardService.
import assert from 'node:assert/strict';
import path from 'node:path';
import { test } from 'node:test';
import { bench } from './bench.mjs';
import { until, write } from './adapter.mjs';

const isolated = folder => ({ CODEX_HOME: path.join(folder, 'codex'), CLAUDE_CONFIG_DIR: path.join(folder, 'claude'), KUVO_TEST_PRICE_FEEDS: 'off', KUVO_TEST_PATH_ONLY: '1' });

test('a renewed subscription restores Grok Build usage without restarting (Rust reader)',{timeout:30000},async t=>{
  const http=await import('node:http');
  const fs=await import('node:fs');
  const {openLine}=await import('./adapter.mjs');
  const now=Date.now(),end=now+7*86400000;
  const period={start:new Date(now).toISOString(),end:new Date(end).toISOString()};
  const token=['e30',Buffer.from(JSON.stringify({sub:'workos|fixture-x-subscriber',exp:Math.floor(now/1000)+3600})).toString('base64url'),'fixture'].join('.');
  let renewed=false;
  const provider=http.createServer((req,res)=>{
    const replies={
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
  await t.test('a first passive read discovers the ended plan',()=>{
    assert.equal(accounts(expired).cursor.problem.kind,'ended');
    assert.deepEqual(expired.rail,[]);
  });
  // A renewed subscription keeps the same sign-in.
  renewed=true;
  assert.equal((await call('POST',base+'/refresh',{})).status,200);
  const active=await until(async()=>{const d=await read();return !d.refreshPending&&d;},'Renewed plan readings did not settle');
  await t.test('a renewed paid tier with nothing used restores its circle',()=>{
    const paid=accounts(active);
    assert.deepEqual(paid.cursor.windows.map(w=>[w.id,w.used,w.resetsAt]),[['total',0,end],['auto',0,end],['grok_bot',0,end]]);
    assert.deepEqual(active.rail.map(r=>r.key),['cursor']);
    assert.equal(active.rows.find(r=>r.service==='cursor').rings.long.used,0);
  });
});
