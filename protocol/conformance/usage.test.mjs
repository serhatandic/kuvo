// Usage preferences through the resident's real service routes, with only isolated accounts.
import { readSetup } from "./setup-store.mjs";
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { test } from 'node:test';
import { bench, setEngineCredentials } from './bench.mjs';
import { boxBinary, request, until, write, openLine, queueReady } from './adapter.mjs';
import { relayDesktop } from './paired.mjs';
import { scriptedCodex, standInCodex, seedCodexSession } from './codex.mjs';
import { route, unsaid, isolated, antigravityOn } from './usage-fixture.mjs';

import './usage-codex-regressions.test.mjs';

test('usage settings survive restart and stale changes do not replace them', async t => {
  const { computer } = await bench(t);
  const box = await computer('Usage', undefined, isolated);
  let resident = box.start();
  let call = box.connect(await resident.ready());
  const initial = await call('GET', route);
  assert.equal(initial.status, 200, initial.text);
  assert.deepEqual(initial.json.data.settings, {});
  const setting = { show: true, period: 'today' };
  const changed = await call('PUT', route, { totalSpend: setting });
  assert.equal(changed.status, 200, changed.text);
  const version = changed.json.data.versions.totalSpend;
  assert.ok(version);
  assert.deepEqual(changed.json.data.settings.totalSpend, setting);
  const stale = await call('PUT', route, { totalSpend: {show: false}, based: {totalSpend: null} });
  assert.equal(stale.status, 200, stale.text);
  assert.deepEqual(stale.json.data.stale, ['totalSpend']);
  assert.deepEqual(stale.json.data.settings.totalSpend, setting);
  await resident.stop();
  resident = box.start();
  call = box.connect(await resident.ready());
  const saved = await call('GET', route);
  assert.equal(saved.status, 200, saved.text);
  assert.deepEqual(saved.json.data.settings.totalSpend, setting);
  assert.equal(saved.json.data.versions.totalSpend, version);
});

test('a stale Codex window cannot replace the current ring (Rust correction)', async t => {
  const codex = await scriptedCodex();
  t.after(() => codex.close());
  // Real adapter credential parsing, with a made-up JWT containing only fixture identifiers.
  const jwt = ['e30', Buffer.from(JSON.stringify({'https://api.openai.com/auth': {chatgpt_account_id:'fixture',chatgpt_user_id:'fixture-user'}})).toString('base64url'), 'fixture'].join('.');
  write(path.join(codex.root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:jwt,account_id:'fixture'}}));
  const listener=await codex.start();
  const reset=Math.floor(Date.now()/1000)+7200;
  const sample=async(used,at)=>{
    write(path.join(codex.root,'codex-limits.json'),JSON.stringify({rateLimits:{primary:{usedPercent:used,windowDurationMins:300,resetsAt:at}}}));
    const answer=await request(listener,'POST','kuvo/agents/api/kuvo/limits/refresh',{});
    assert.equal(answer.status,200,answer.text);
    const data=await until(async()=>{
      const reply=await request(listener,'GET','kuvo/agents/api/kuvo/limits');
      return !reply.json.data.refreshPending&&reply.json.data;
    },'The native reading did not settle');
    return {ring:data.rows.find(row=>row.provider==='codex-cli')?.rings.short,notices:data.notices};
  };
  const first=await sample(17,reset);
  assert.equal(first.ring.used,0.17);
  assert.equal(first.ring.resetsAt,reset*1000);
  const stale=await sample(99,reset-3600);
  assert.deepEqual(stale.ring,first.ring);
  const falseRefill=await sample(0,reset+7200);
  assert.deepEqual(falseRefill.ring,first.ring);
  const accepted=await sample(18,reset);
  assert.equal(accepted.ring.used,0.18);
  assert.equal(accepted.ring.resetsAt,reset*1000);
  assert.equal(accepted.notices.length,0);
});

async function noticeFixture(t) {
  const codex=await scriptedCodex();
  t.after(()=>codex.close());
  const jwt=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:'fixture',chatgpt_user_id:'fixture-user'}})).toString('base64url'),'fixture'].join('.');
  write(path.join(codex.root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:jwt,account_id:'fixture'}}));
  const listener=await codex.start();
  const id='ses_usage_notices';
  codex.seed(id);
  const settings=await request(listener,'PUT',route,{notifications:{underTenPercent:true,healthyToClose:true,closeToRunningOut:true}});
  assert.equal(settings.status,200,settings.text);
  const reset=Math.floor(Date.now()/1000)+7200;
  const read=async tail=>{
    const answer=await request(listener,'GET',tail??'kuvo/agents/api/kuvo/limits');
    assert.equal(answer.status,200,answer.text);
    return answer.json;
  };
  let turns=0;
  const sample=async(used,at=reset)=>{
    const text='sample '+ ++turns;
    codex.script(text,[['account/rateLimits/updated',{rateLimits:{primary:{usedPercent:used,windowDurationMins:300,resetsAt:at}}}]]);
    await codex.prompt(id,text);
    await codex.idles(id, turns);
    return until(async()=>{
      const data=(await read()).data;
      const ring=data.rows.find(row=>row.provider==='codex-cli')?.rings.short;
      return ring?.used===used/100 && data;
    },'The accepted sample did not reach the limits route');
  };
  const setting=async value=>{
    const response=await request(listener,'PUT',route,value);assert.equal(response.status,200,response.text);
  };
  return {read,sample,reset,setting,codex,id,call:(...args)=>request(listener,...args)};
}
test('a crossing of ten percent remaining is told only once in its current window (Rust correction)',async t=>{
  const {sample,reset}=await noticeFixture(t);
  await sample(89);
  const crossed=await sample(91);
  assert.equal(crossed.notices.filter(n=>n.milestone==='underTenPercent').length,1);
  await sample(90,reset+60);
  const repeated=await sample(92,reset+120);
  assert.deepEqual(repeated.notices.map(n=>n.id),crossed.notices.map(n=>n.id));
});
test('ordinary turn readings stay live without rewriting the cache, while new warnings are durable immediately',async t=>{
  const fs=await import('node:fs');
  const {read,reset,codex,id}=await noticeFixture(t);
  // Completed turns now have an independent maker read (325ec30242), which
  // legitimately persists its facts. Test the cadence of live samples in a single turn.
  const event=used=>['account/rateLimits/updated',{rateLimits:{primary:{usedPercent:used,windowDurationMins:300,resetsAt:reset}}}];
  codex.script('live readings',[event(89),{until:'live-90'},event(90),{until:'live-91'},event(91),{until:'live-finished'}]);
  await codex.prompt(id,'live readings');
  const sampled=used=>until(async()=>{
    const data=(await read()).data;
    return data.rows.find(r=>r.provider==='codex-cli')?.rings.short?.used===used/100&&data;
  },'The in-flight turn did not publish its quota sample');
  try{
    await sampled(89);
    const file=path.join(codex.home,'agents','usage','accepted-limits.json');
    // Insights also saves the account order here, once it counts the prompt that began this turn.
    // Let that independent write finish before comparing the cache across the two live readings.
    const first=await until(()=>{
      const bytes=fs.readFileSync(file);
      return Object.entries(JSON.parse(bytes).rail_use??{}).some(([key,use])=>key.endsWith('/codex-cli')&&use.turns===1)&&bytes;
    },'Insights did not count the live Codex turn in the saved account order');
    codex.go('live-90');
    await sampled(90);
    assert.deepEqual(fs.readFileSync(file),first,'Ordinary live turn samples do not rewrite the retained cache within 30 seconds');
    codex.go('live-91');
    const crossing=await sampled(91);
    const fact=crossing.notices.find(n=>n.milestone==='underTenPercent');assert.ok(fact);
    const saved=JSON.parse(fs.readFileSync(file,'utf8'));
    assert.ok(Object.values(saved.entries).some(entry=>entry.notices?.some(n=>n.id===fact.id)));
  }finally{codex.go('live-90');codex.go('live-91');codex.go('live-finished');}
  await codex.idles(id,1);
});
test('usage warnings arrive through the existing in-app notice history (Rust correction)',async t=>{
  const {sample,read}=await noticeFixture(t);
  await sample(89);
  const crossed=await sample(91);
  const fact=crossed.notices.find(n=>n.milestone==='underTenPercent');
  assert.ok(fact);
  const notice=await until(async()=>{
    const data=await read('kuvo/notices');
    return data.notices.find(n=>n.notice.data?.notice===fact.id);
  },'The quota warning did not arrive in the notice history');
  assert.equal(notice.notice.category,'usage');
  assert.equal(notice.notice.title,'Almost Out');
});
test('a hidden limit learns a new baseline without a stale warning when shown again',async t=>{
  const layout=placed=>({layout:{placed,providerOrder:[],metricOrder:{},pinned:[],expanded:[],expandOnEnable:[],seeded:[]}});
  for(const [hide,show] of [[{providers:{known:['codex'],enabled:[]}},{providers:{known:['codex'],enabled:['codex']}}],[layout([]),layout(['codex.session'])]]){
    const {sample,setting,codex}=await noticeFixture(t);
    await sample(89);
    await setting(hide);
    assert.equal((await sample(91)).notices.length,0);
    await setting(show);
    assert.equal((await sample(92)).notices.length,0);
    await codex.stop();
  }
});
test('turn notice toggles suppress the disabled warning without consuming it',async t=>{
  for(const other of [false,true]){
    const {sample,setting,codex}=await noticeFixture(t);
    await setting({notifications:{underTenPercent:false,healthyToClose:other,closeToRunningOut:other}});
    await sample(89);
    assert.equal((await sample(91)).notices.length,0);
    await setting({notifications:{underTenPercent:true,healthyToClose:other,closeToRunningOut:other}});
    const shown=(await sample(92)).notices;
    assert.deepEqual(shown.map(n=>n.milestone),['underTenPercent']);
    await sample(93);
    assert.deepEqual((await sample(94)).notices.map(n=>n.id),shown.map(n=>n.id));
    await codex.stop();
  }
});
test('a retained usage alert catches up after restart with the maker time, not the restart time',async t=>{
  const fs=await import('node:fs');
  const {sample,codex}=await noticeFixture(t);
  await sample(89);
  const journal=path.join(codex.home,'run','notices','told.json');
  fs.rmSync(journal,{force:true});
  fs.mkdirSync(journal,{recursive:true}); // The fixture makes only this derived journal unwritable.
  const data=await sample(91);
  const fact=data.notices.find(n=>n.milestone==='underTenPercent');assert.ok(fact);
  fs.rmSync(journal,{recursive:true});
  await sample(92);
  const retry=await until(async()=>{
    const result=await request(codex.listener,'GET','kuvo/notices');
    return result.json.notices.find(n=>n.notice.data?.notice===fact.id);
  },'A failed in-app receipt was not retried on the next observation');
  assert.equal(retry.at,fact.at);
  await codex.stop();
  const cache=path.join(codex.home,'agents','usage','accepted-limits.json');
  const kept=JSON.parse(fs.readFileSync(cache,'utf8'));
  const at=Date.now()-120000;
  for(const entry of Object.values(kept.entries))for(const notice of entry.notices??[])if(notice.id===fact.id){
    notice.at=at;
    entry.notices.push({...notice,id:'fixture-old-alert',at:Date.now()-660000},{...notice,id:'fixture-expired-alert',resetsAt:Date.now()-1});
    break;
  }
  write(cache,JSON.stringify(kept));
  // A crash or failed journal write may leave the accepted fact without its
  // in-app receipt. Restart must catch up that still-current fact once.
  fs.rmSync(journal,{force:true});
  let listener=await codex.start();
  const read=async()=>{const result=await request(listener,'GET','kuvo/notices');assert.equal(result.status,200,result.text);return result.json.notices.filter(n=>n.notice.data?.notice===fact.id);};
  const caught=await until(async()=>{const notices=await read();return notices.length&&notices;},'A retained usage alert did not reach the notice history after restart');
  assert.equal(caught.length,1);assert.equal(caught[0].at,at);assert.equal(caught[0].notice.data.at,String(at));
  const all=(await request(listener,'GET','kuvo/notices')).json.notices;
  assert.equal(all.some(n=>['fixture-old-alert','fixture-expired-alert'].includes(n.notice.data?.notice)),false);
  await codex.stop();listener=await codex.start();assert.equal((await read()).length,1);
});
test('the Helper menu and warning facts use the same accepted reading (Rust correction)',async t=>{
  const {sample,read}=await noticeFixture(t);
  await sample(89);
  const crossed=await sample(91);
  const menu=await read('kuvo/box/at-work');
  const ring=menu.rings.find(r=>r.service==='codex').short;
  assert.equal(ring.used,crossed.rows.find(r=>r.service==='codex').rings.short.used);
  assert.equal(Math.round((1-ring.used)*100),Math.round(crossed.notices.find(n=>n.milestone==='underTenPercent').remaining*100));
  assert.equal(ring.level,'over');
});
test('a remote usage warning is visible in the existing merged notice feed without a second local copy',{timeout:120000},async t=>{
  const http=await import('node:http');
  const {openLine}=await import('./adapter.mjs');
  const now=Date.now(),reset=Math.floor(now/1000)+7200;
  let used=89;
  const maker=http.createServer((req,res)=>{
    assert.equal(req.headers.authorization,'Bearer fixture-notice-holder');
    res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify({plan_type:'plus',rate_limit:{primary_window:{used_percent:used,limit_window_seconds:18000,reset_at:reset}}}));
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer,leases}=await bench(t);
  const env=folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'});
  const studio=await computer('NoticeStudio',undefined,env),lab=await computer('NoticeLab',undefined,env);
  setEngineCredentials(studio,[{integrationID:'openai',active:true,value:{type:'oauth',access:'fixture-notice-holder',expires:now+3600000,metadata:{accountID:'fixture-notice-owner'}}}]);
  const main=studio.connect(await studio.start().ready()),base='kuvo/agents/api/kuvo/limits';
  assert.equal((await main('PUT',route,{notifications:{underTenPercent:true,healthyToClose:false,closeToRunningOut:false}})).status,200);
  const refresh=async value=>{
    assert.equal((await main('POST',base+'/refresh',{})).status,200);
    return until(async()=>{const data=(await main('GET',base)).json.data;return !data.refreshPending&&data.rows.find(r=>r.provider==='openai')?.rings?.short?.used===value&&data;},'Notice maker reading did not settle');
  };
  await refresh(.89);
  const setup=await main('GET','kuvo/setup');
  const invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'NoticeStudio did not claim its relay lease');
  const joined=await lab.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  const listener=await lab.start().ready(),other=lab.connect(listener);
  await until(async()=>{const data=(await other('GET',base)).json.data;return data.rows.find(r=>r.provider==='openai')?.rings?.short?.used===.89;},'Lab did not learn the source account',30000,100);
  const line=await openLine(listener,'','kuvo/setup/notices/events',{},30000);
  try{
    assert.equal(line.status,200);
    used=91;const crossed=await refresh(.91);const fact=crossed.notices.find(n=>n.milestone==='underTenPercent');assert.ok(fact);
    let found;
    for await(const frame of line.frames()){
      const matches=(frame.notices??[]).filter(n=>n.notice?.data?.notice===fact.id);
      if(matches.length){found=matches;break;}
    }
    assert.equal(found?.length,1);assert.equal(found[0].computer.name,'NoticeStudio');assert.equal(found[0].at,fact.at);
    assert.ok(!(await other('GET','kuvo/notices')).json.notices.some(n=>n.notice.data?.notice===fact.id));
  }finally{line.close();}
});

test('usage import is once-only and older clients preserve settings they do not know',async t=>{
  const {computer}=await bench(t);
  const box=await computer('Import',undefined,isolated);
  const resident=box.start();
  const call=box.connect(await resident.ready());
  const notifications={underTenPercent:true,healthyToClose:false,closeToRunningOut:false};
  assert.equal((await call('PUT',route,{notifications})).status,200);
  const first=await call('POST',route+'/import',{totalSpend:{show:true,futureField:'kept'},notifications:{...notifications,underTenPercent:false},codexFallback:'not-a-real-model'});
  assert.equal(first.status,200,first.text);
  assert.deepEqual(first.json.data.took,['totalSpend']);
  assert.equal(first.json.data.imported,true);
  assert.deepEqual(first.json.data.settings.notifications,notifications);
  const again=await call('POST',route+'/import',{totalSpend:{show:false}});
  assert.equal(again.status,200,again.text);
  assert.deepEqual(again.json.data.took,[]);
  const edited=await call('PUT',route,{totalSpend:{show:false}});
  assert.equal(edited.status,200,edited.text);
  assert.deepEqual(edited.json.data.settings.totalSpend,{show:false,futureField:'kept'});
  const invalid=await call('PUT',route,{notifications:{underTenPercent:true}});
  assert.equal(invalid.status,400,invalid.text);
});

test('manual refresh reads Codex on demand, not on an idle startup (Rust reader)',async t=>{
  const codex=await scriptedCodex();
  t.after(()=>codex.close());
  const jwt=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:'fixture',chatgpt_user_id:'fixture-user'}})).toString('base64url'),'fixture'].join('.');
  write(path.join(codex.root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:jwt,account_id:'fixture'}}));
  const reset=Math.floor(Date.now()/1000)+7200;
  write(path.join(codex.root,'codex-limits.json'),JSON.stringify({rateLimits:{primary:{usedPercent:27,windowDurationMins:300,resetsAt:reset}}}));
  const listener=await codex.start();
  assert.equal(codex.sent('account/rateLimits/read').length,0);
  const updated=await request(listener,'POST','kuvo/agents/api/kuvo/limits/refresh',{});
  assert.equal(updated.status,200,updated.text);
  const data=await until(async ()=>{
    const reply=await request(listener,'GET','kuvo/agents/api/kuvo/limits');
    return reply.json.data.rows.find(row=>row.provider==='codex-cli')?.rings.short?.used===0.27;
  },'Refresh did not publish the maker’s current reading');
  assert.ok(data);
  assert.equal(codex.sent('account/rateLimits/read').length,1);
});

test('Insights with an index that cannot be opened says so in plain words',async t=>{
  const {computer}=await bench(t);
  const box=await computer('Insights',undefined,isolated);
  // (A folder where its index goes: nothing can open it.)
  const {mkdirSync}=await import('node:fs');
  mkdirSync(path.join(box.home,'agents','usage','insights-2.sqlite'),{recursive:true});
  const call=box.connect(await box.start().ready());
  for(const route of ['kuvo/agents/api/kuvo/insights?period=7&zone=UTC','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC']){
    const answer=await call('GET',route);
    assert.equal(answer.status,503,answer.text);
    assert.equal(answer.json.message,'Insights is unavailable on this computer.');
  }
});

test('Insights catches up before first open and folds changed transcripts without double-counting (Rust reader)',async t=>{
  const {computer}=await bench(t);
  const box=await computer('Insights',undefined,isolated);
  const now=Date.now();
  const id='ses_usage_insight';
  const model={providerID:'claude-code',id:'claude-opus-4-6'};
  write(path.join(box.home,'agents','sessions',id,'session.json'),JSON.stringify({id,title:'A fixture',model,time:{created:now-1000,updated:now},location:{directory:box.home}}));
  write(path.join(box.home,'agents','sessions',id,'messages.json'),JSON.stringify([{id:'step_fixture',type:'assistant',time:{created:now-1000,completed:now},model,tokens:{input:100,output:50,cache:{read:500,write:2}},content:[]}]));
  const listener=await box.start().ready();
  const call=box.connect(listener);
  const db=path.join(box.home,'agents','usage','insights-2.sqlite');
  const {existsSync}=await import('node:fs');
  const {DatabaseSync}=await import('node:sqlite');
  const counted=()=>{
    if(!existsSync(db))return 0;
    let index;
    try {index=new DatabaseSync(db,{readOnly:true});return Number(index.prepare('SELECT COUNT(*) AS n FROM event WHERE human=0').get().n);}
    catch{return 0;}
    finally{index?.close();}
  };
  await until(()=>counted()===1,'The idle startup catch-up did not index the fixture before opening Insights');
  const first=await call('GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC');
  assert.equal(first.status,200,first.text);
  assert.equal(first.json.data.totals.calls,1);
  assert.equal(first.json.data.totals.processed,652);
  assert.equal(first.json.data.totals.tokens,152);
  assert.equal(existsSync(db),true);
  const second=await call('GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC');
  assert.equal(second.status,200,second.text);
  assert.deepEqual(second.json.data.totals,first.json.data.totals);
  const messages=path.join(box.home,'agents','sessions',id,'messages.json');
  const {readFileSync}=await import('node:fs');
  const original=JSON.parse(readFileSync(messages,'utf8'));
  write(messages,JSON.stringify([...original,{...original[0],id:'step_fixture_2'}]));
  const askedAt=Date.now();
  const refreshed=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1');
  assert.equal(refreshed.status,200,refreshed.text);assert.equal(refreshed.json.data.totals.tokens,1304);
  assert.ok(refreshed.json.data.countedAt>=askedAt);assert.equal(refreshed.json.data.asOf,undefined);
  await until(()=>counted()===2,'A changed transcript was not folded before the next Insights query');
  const updated=await call('GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC');
  assert.equal(updated.json.data.totals.calls,2);
  assert.equal(updated.json.data.totals.processed,1304);
});

// A missing or expiring plan now warrants an idle app-server read. Keep both
// the plan and the window current so only the new log entry changes the ring.
async function seedCurrentCodex(codex, reset) {
  const {createHash}=await import('node:crypto');
  const identity=createHash('sha256').update('kuvo-code plan limits account v1\nchatgpt:fixture/fixture-user').digest('hex').slice(0,16);
  const checked=Date.now()-60000;
  write(path.join(codex.home,'agents','limits.json'),JSON.stringify({accounts:{'codex-cli':{
    identity,plan:'Plus',checked,next:checked+600000,
    windows:[{id:'primary',used:.12,read:checked,source:'usage',minutes:300,resetsAt:reset*1000}],
  }},holds:{}}));
}

test('a subscribed rail reads Codex logs without starting an app-server (Rust reader)',async t=>{
  const codex=await scriptedCodex();
  t.after(()=>codex.close());
  const jwt=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:'fixture',chatgpt_user_id:'fixture-user'}})).toString('base64url'),'fixture'].join('.');
  write(path.join(codex.root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:jwt,account_id:'fixture'}}));
  const reset=Math.floor(Date.now()/1000)+7200;
  const log=path.join(codex.root,'.codex','sessions','rate-limits.jsonl');
  await seedCurrentCodex(codex,reset);
  const listener=await codex.start();
  const {openLine}=await import('./adapter.mjs');
  const line=await openLine(listener,'','kuvo/agents/api/kuvo/limits/events');
  try {
    assert.equal(line.status,200);
    write(log,JSON.stringify({timestamp:new Date().toISOString(),type:'event_msg',payload:{type:'token_count',rate_limits:{primary:{used_percent:31,window_minutes:300,resets_at:reset}}}})+'\n');
    for await(const frame of line.frames()){
      if(frame.changed){
        const answer=await request(listener,'GET','kuvo/agents/api/kuvo/limits');
        if(answer.json.data.rows.find(r=>r.provider==='codex-cli')?.rings.short?.used===0.31)break;
      }
    }
    assert.equal(codex.sent('account/rateLimits/read').length,0);
    assert.equal(codex.sent('initialize').length,0);
    const fs=await import('node:fs');
    fs.unlinkSync(path.join(codex.root,'.codex','auth.json'));
    const signedOut=await request(listener,'GET','kuvo/agents/api/kuvo/limits');
    assert.ok(!signedOut.json.data.accounts.some(a=>a.provider==='codex-cli'));
  } finally {line.close();}
});

test('a portable transcript contributes its tokens and cache reads to Insights on either box',async t=>{
  const {computer}=await bench(t);
  const box=await computer('Portable',undefined,isolated);
  const now=Date.now()-1000;
  const id='ses_usage_portable';
  const model={providerID:'claude-code',id:'claude-opus-4-6'};
  write(path.join(box.home,'agents','sessions',id,'session.json'),JSON.stringify({id,title:'Usage fixture',model,agent:'build',projectID:'fixture',time:{created:now-1000,updated:now},location:{directory:box.home}}));
  write(path.join(box.home,'agents','sessions',id,'agent.json'),JSON.stringify({threads:{}}));
  write(path.join(box.home,'agents','sessions',id,'messages.json'),JSON.stringify([{id:'step_fixture',type:'assistant',time:{created:now-1000,completed:now},model,agent:'build',tokens:{input:100,output:50,cache:{read:500,write:2}},content:[]}]));
  const listener=await box.start().ready();
  const call=box.connect(listener);
  const answer=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1');
  assert.equal(answer.status,200,answer.text);
  assert.equal(answer.json.data.totals.tokens,652);
  assert.equal(answer.json.data.totals.cacheRate,500/602);
});

test('the empty limits answer states every service and refresh state in the contract order',async t=>{
  const {computer}=await bench(t);
  const box=await computer('Limits',undefined,isolated);
  const listener=await box.start().ready();
  const answer=await request(listener,'GET','kuvo/agents/api/kuvo/limits');
  assert.equal(answer.status,200,answer.text);
  const data=answer.json.data;
  // Kuvo leaves Antigravity out while its plan limits are off (Google's terms).
  const services=['claude','codex','cursor','grok','antigravity','copilot','openrouter','zai','opencode'];
  assert.deepEqual(data.services,services.filter(s=>s!=='antigravity'));
  assert.equal(data.refreshFailed,false);
  assert.equal(data.refreshPending,false);
  assert.deepEqual(data.accounts,[]);
  assert.deepEqual(data.rows,[]);
  const settings=await request(listener,'GET',route);assert.equal(settings.status,200,settings.text);
  // (Nothing of Devin, which Kuvo doesn't offer.)
  const availability=[];
  assert.deepEqual(data.notificationAvailability,availability);
  assert.deepEqual(settings.json.data.notificationAvailability,availability);
});

test('an unreadable accepted-limit cache cannot prevent the resident from opening or be overwritten (Rust reader)',async t=>{
  const {computer}=await bench(t);
  const box=await computer('FutureLimits',undefined,isolated);
  const file=path.join(box.home,'agents','usage','accepted-limits.json');
  const kept=JSON.stringify({version:999,entries:{}});
  write(file,kept);
  const call=box.connect(await box.start().ready());
  const answer=await call('GET','kuvo/agents/api/kuvo/limits');
  assert.equal(answer.status,200,answer.text);
  assert.equal(answer.json.data.refreshFailed,true);
  const {readFileSync}=await import('node:fs');
  assert.equal(readFileSync(file,'utf8'),kept);
});

test('engine credential plans are read with their own sign-ins and display bounded counts and credits (Rust reader)',async t=>{
  const http=await import('node:http');
  const crypto=await import('node:crypto');
  const answered=[];
  const now=Date.now();
  const reset=Math.floor(now/1000)+7200;
  const replies={
    '/chatgpt':{plan_type:'plus',rate_limit:{primary_window:{used_percent:30,limit_window_seconds:18000,reset_at:reset}},credits:{has_credits:true,balance:'821.9'},rate_limit_reset_credits:{available_count:0}},
    '/grok':{config:{currentPeriod:{start:new Date(now-3*86400000).toISOString(),end:new Date(now+4*86400000).toISOString()},creditUsagePercent:64}},
    '/grokSettings':{subscription_tier_display:'SuperGrok Heavy'},
    '/copilot':{login:'Ada-L',copilot_plan:'individual_pro',quota_reset_date:new Date(now+86400000).toISOString(),quota_snapshots:{premium_interactions:{entitlement:300,remaining:120,percent_remaining:40}}},
    '/openrouterKey':{data:{limit:null,is_free_tier:false}},
    '/openrouterCredits':{data:{total_credits:20,total_usage:7.5}},
    '/zai':{data:{limits:[{type:'TOKENS_LIMIT',unit:3,number:5,percentage:12,nextResetTime:reset*1000},{type:'TIME_LIMIT',currentValue:40,usage:100}]}},
    '/opencodeGo':{usage:{rolling:{percent:9,resetsAt:new Date(reset*1000).toISOString()},weekly:{percent:21,resetsAt:new Date(now+4*86400000).toISOString()},monthly:{percent:34,resetsAt:new Date(now+20*86400000).toISOString()}}}
  };
  let rejectRouter=false;
  const provider=http.createServer((req,res)=>{
    answered.push({url:req.url,auth:req.headers.authorization,account:req.headers['chatgpt-account-id']});
    if(rejectRouter&&req.url==='/openrouterKey'){res.writeHead(401,{'Content-Type':'application/json'});res.end('{}');return;}
    const reply=replies[req.url];
    res.writeHead(reply?200:404,{'Content-Type':'application/json'});res.end(JSON.stringify(reply??{}));
  });
  await new Promise(resolve=>provider.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{provider.close(resolve);provider.closeAllConnections();}));
  const {computer}=await bench(t);
  const box=await computer('EngineLimits',undefined,folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+provider.address().port+'/'}));
  const sign=(integrationID,value,active=true)=>({integrationID,active,value});
  setEngineCredentials(box,[
    sign('openai',{type:'oauth',access:'fixture-chatgpt',expires:now+3600000,metadata:{accountID:'fixture-account'}}),
    sign('xai',{type:'oauth',access:['e30',Buffer.from(JSON.stringify({sub:'fixture-xai-user'})).toString('base64url'),'fixture'].join('.'),expires:now+3600000}),
    sign('github-copilot',{type:'oauth',refresh:'fixture-github',access:'short-lived',expires:now-1}),
    sign('openrouter',{type:'api',key:'fixture-router'}),
    sign('zai-coding-plan',{type:'api',key:'fixture-zai'}),
    sign('opencode-go',{type:'api',key:'fixture-go'}),
    sign('anthropic',{type:'api',key:'unused'},false),
  ]);
  const call=box.connect(await box.start().ready());
  assert.equal(answered.length,0);
  const reply=await call('POST','kuvo/agents/api/kuvo/limits/refresh',{});
  assert.equal(reply.status,200,reply.text);
  const data=await until(async()=>{
    const response=await call('GET','kuvo/agents/api/kuvo/limits');
    return !response.json.data.refreshPending&&response.json.data;
  },'Engine plan read did not settle');
  const accounts=Object.fromEntries(data.accounts.map(row=>[row.provider,row]));
  assert.equal(accounts.openai.plan,'Plus');
  assert.equal(accounts.openai.windows[0].used,0.3);
  // (The count of resets says when it was asked for: it goes by its own time.)
  const {read:counted,...resets}=accounts.openai.extras[1];assert.ok(counted>=now&&counted<=Date.now());
  assert.deepEqual([accounts.openai.extras[0],resets],[{kind:'left',id:'credits',name:'Extra Usage',amount:821,unit:'credits'},{kind:'resets',id:'resets',name:'Rate Limit Resets',count:0,usable:false}]);
  assert.equal(accounts.xai.windows[0].used,0.64);assert.equal(accounts.xai.plan,'SuperGrok Heavy');
  assert.equal(accounts.xai.windows[0].minutes,10080);assert.equal(accounts.xai.windows[0].resetsAt,now+4*86400000);
  assert.deepEqual(Object.fromEntries(Object.entries(accounts).map(([id,a])=>[id,a.service])),{openai:'codex',xai:'grok','github-copilot':'copilot',openrouter:'openrouter','zai-coding-plan':'zai','opencode-go':'opencode'});
  assert.deepEqual(accounts['github-copilot'].windows[0].amount,{used:180,limit:300,unit:'requests'});
  assert.deepEqual(accounts.openrouter.balance,{left:12.5,limit:20,unit:'usd'});
  assert.equal(accounts['zai-coding-plan'].windows.find(w=>w.id==='web_search').used,0.4);
  assert.equal(accounts['opencode-go'].windows.find(w=>w.id==='rolling').used,0.09);
  assert.equal(answered.find(r=>r.url==='/copilot').auth,'token fixture-github');
  assert.deepEqual(answered.find(r=>r.url==='/chatgpt'),{url:'/chatgpt',auth:'Bearer fixture-chatgpt',account:'fixture-account'});
  assert.equal(data.refreshFailed,false);
  const identity=raw=>crypto.createHash('sha256').update('kuvo-code plan limits account v1\n'+raw).digest('hex').slice(0,16);
  assert.equal(accounts.openrouter.identity,identity('key:fixture-router'));
  assert.equal(accounts['github-copilot'].identity,identity('github:ada-l'));
  assert.equal(accounts.xai.identity,identity('xai:fixture-xai-user'));
  for(const secret of ['Ada-L','ada-l','fixture-router','fixture-github','fixture-xai-user'])assert.ok(!JSON.stringify(data).includes(secret));
  const base='kuvo/agents/api/kuvo/limits';
  const refresh=async()=>{assert.equal((await call('POST',base+'/refresh',{})).status,200);return until(async()=>{const response=await call('GET',base);return !response.json.data.refreshPending&&response.json.data;},'Engine fixture refresh did not settle');};
  // GitHub logins are case-insensitive, including when two sign-ins name the
  // same account. A changed credential must not inherit another login's ring.
  replies['/copilot'].login='ada-l';setEngineCredentials(box,box.engine.credentials.map(c=>c.integrationID==='github-copilot'?sign(c.integrationID,{...c.value,refresh:'fixture-github-other'}):c));
  const same=(await refresh()).accounts.find(a=>a.provider==='github-copilot');assert.equal(same.identity,accounts['github-copilot'].identity);
  replies['/copilot'].login='Bob';replies['/copilot'].quota_snapshots.premium_interactions={entitlement:300,remaining:290,percent_remaining:290/300*100};
  setEngineCredentials(box,box.engine.credentials.map(c=>c.integrationID==='github-copilot'?sign(c.integrationID,{...c.value,refresh:'fixture-github-bob'}):c));
  const switched=(await refresh()).accounts.find(a=>a.provider==='github-copilot');
  assert.equal(switched.identity,identity('github:bob'));assert.deepEqual(switched.windows[0].amount,{used:10,limit:300,unit:'requests'});
  rejectRouter=true;const denied=(await refresh()).accounts.find(a=>a.provider==='openrouter');assert.equal(denied.problem.kind,'failed');assert.deepEqual(denied.balance,accounts.openrouter.balance);
  const count=answered.filter(r=>r.url==='/openrouterKey').length;
  rejectRouter=false;const restored=(await refresh()).accounts.find(a=>a.provider==='openrouter');
  assert.equal(restored.problem,undefined);assert.equal(restored.identity,accounts.openrouter.identity);assert.equal(answered.filter(r=>r.url==='/openrouterKey').length,count+1);
});

test('Claude Code answers its plan via its own demand-started control process (Rust reader)',async t=>{
  const {scriptedClaude}=await import('./claude.mjs');
  const claude=await scriptedClaude();
  // (Claude's own folder, given as Claude Code is given one: no Keychain to read on a Mac.)
  const config=claude.env.CLAUDE_CONFIG_DIR??=path.join(claude.env.HOME,'claude-config');
  t.after(()=>claude.close());
  write(path.join(config,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:'usage-fixture',organizationUuid:'fixture-org'}}));
  write(path.join(config,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-plan',expiresAt:Date.now()+3600000}}));
  const reset=new Date(Date.now()+7200000).toISOString();
  write(path.join(claude.env.HOME,'claude-usage.json'),JSON.stringify({subscription_type:'max',rate_limits_available:true,rate_limits:{five_hour:{utilization:42,resets_at:reset},seven_day:{utilization:17,resets_at:reset},extra_usage:{is_enabled:true,used_credits:1234,monthly_limit:5000}}}));
  const listener=await claude.start();
  assert.equal(claude.heard().filter(row=>row.request?.subtype==='get_usage').length,0);
  const answer=await request(listener,'POST','kuvo/agents/api/kuvo/limits/refresh',{});
  assert.equal(answer.status,200,answer.text);
  const account=await until(async()=>{
    const response=await request(listener,'GET','kuvo/agents/api/kuvo/limits');
    return response.json.data.accounts.find(row=>row.provider==='claude-code'&&row.windows.length);
  },'Claude did not report the plan’s usage');
  assert.equal(account.plan,'Max');
  assert.equal(account.windows.find(w=>w.id==='five_hour').used,0.42);
  // The model picker names its account's plan, as its usage was read.
  const offered=await until(async()=>(await request(listener,'GET','kuvo/models/offered',undefined,{},45000)).json?.providers?.find(row=>row.id==='claude-code'&&row.account),'Claude was never offered');
  assert.equal(offered.account.plan,'Max');
  assert.deepEqual(account.extras.find(e=>e.id==='extra_usage'),{kind:'capped',id:'extra_usage',name:'Extra Usage',amount:12.34,limit:50,unit:'usd'});
  // The account identity file alone is not an OAuth sign-in.
  const fs=await import('node:fs');
  fs.unlinkSync(path.join(config,'.credentials.json'));
  const signedOut=await request(listener,'GET','kuvo/agents/api/kuvo/limits');
  assert.ok(!signedOut.json.data.accounts.some(a=>a.provider==='claude-code'));
});

test('Claude Code 2.1.348 usage with null meters is read, and an unreadable answer says so', async t => {
  const {scriptedClaude}=await import('./claude.mjs');
  const claude=await scriptedClaude();
  const config=claude.env.CLAUDE_CONFIG_DIR??=path.join(claude.env.HOME,'claude-config');
  t.after(()=>claude.close());
  write(path.join(config,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:'usage-fixture',organizationUuid:'fixture-org'}}));
  write(path.join(config,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-plan',expiresAt:Date.now()+3600000}}));
  const recorded=JSON.parse(fs.readFileSync(new URL('../../box/crates/kuvo_agents/tests/fixtures/claude-usage-2.1.348.jsonl',import.meta.url),'utf8').trim());
  // (The recorded answer's windows reset at fixed dates; keep them current so only the reading counts.)
  const usage=recorded.response.response,soon=new Date(Date.now()+7200000).toISOString();
  usage.rate_limits.five_hour.resets_at=soon;
  for(const meter of usage.rate_limits.model_scoped??[])if(meter?.resets_at)meter.resets_at=new Date(Date.now()+5*86400000).toISOString();
  write(path.join(claude.env.HOME,'claude-usage.json'),JSON.stringify(usage));
  const listener=await claude.start(),base='kuvo/agents/api/kuvo/limits';
  const refresh=async()=>{
    const answer=await request(listener,'POST',base+'/refresh',{});
    assert.equal(answer.status,200,answer.text);
    return until(async()=>{
      const response=await request(listener,'GET',base);
      const row=response.json.data.accounts.find(account=>account.provider==='claude-code');
      return row && !response.json.data.refreshPending && row;
    },'Claude did not report the recorded 2.1.348 usage');
  };
  const read=await refresh();
  assert.equal(read.plan,'Max');
  assert.equal(read.problem,undefined);
  assert.deepEqual(read.windows.map(window=>[window.id,window.used,window.minutes]),[['five_hour',.34,300],['seven_day_opus',.11,10080]]);
  const reset=new Date(Date.now()+7200000).toISOString();
  write(path.join(claude.env.HOME,'claude-usage.json'),JSON.stringify({subscription_type:'max',rate_limits_available:true,rate_limits:{five_hour:{utilization:34,resets_at:reset},seven_day:{utilization:'malformed',resets_at:reset}}}));
  assert.equal((await request(listener,'POST',base+'/refresh',{})).status,200);
  const failed=await until(async()=>{
    const response=await request(listener,'GET',base);
    const row=response.json.data.accounts.find(account=>account.provider==='claude-code');
    return row?.problem?.reason==='invalid-response' && row;
  },'Claude did not report an unreadable answer');
  assert.equal(failed.problem.kind,'failed');
  assert.equal(failed.problem.message,"Claude Code returned an answer Kuvo couldn't read.");
});

test('a Codex reset is offered without spending, journaled before the maker, and replayed once after restart (Rust reader)', async t=>{
  const codex=await scriptedCodex();
  t.after(()=>codex.close());
  const makeAuth=id=>['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:id,chatgpt_user_id:'fixture-user'}})).toString('base64url'),'fixture'].join('.');
  const auth=path.join(codex.root,'.codex','auth.json');
  write(auth,JSON.stringify({tokens:{access_token:makeAuth('fixture'),account_id:'fixture'}}));
  const reset=Math.floor(Date.now()/1000)+7200;
  write(path.join(codex.root,'codex-limits.json'),JSON.stringify({accountId:'fixture',rateLimits:{planType:'plus',primary:{usedPercent:100,windowDurationMins:300,resetsAt:reset}},rateLimitResetCredits:{availableCount:2,credits:[{id:'late',status:'available',expiresAt:reset+7200},{id:'soon',status:'available',expiresAt:reset+3600}]}}));
  let listener=await codex.start();
  const base='kuvo/agents/api/kuvo/limits';
  const refresh=async()=>{
    const reply=await request(listener,'POST',base+'/refresh',{});
    assert.equal(reply.status,200,reply.text);
    return until(async()=>{
      const r=await request(listener,'GET',base);
      return !r.json.data.refreshPending&&r.json.data.rows.find(row=>row.provider==='codex-cli'&&row.extras?.some(e=>e.kind==='resets'));
    },'The Codex reset inventory did not arrive');
  };
  const read=await refresh();
  const row=read.id;
  assert.deepEqual(unsaid(read.card.resets.words),[{text:'2 resets left',tone:'muted'},{text:', next expires ',at:(reset+3600)*1000,as:'date',tone:'muted'}]);
  assert.equal(read.card.resets.action,'Use a Reset');
  assert.equal(read.card.resets.confirm.message,'Codex’s usage limits start over now.');
  const post=body=>request(listener,'POST',base+'/reset',body);
  const offer=await post({row});
  assert.equal(offer.status,200,offer.text);
  assert.equal(offer.json.data.count,2);
  assert.equal(offer.json.data.always,false);
  assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,0);
  // The maker sees the spend but cannot say it went through. The resident is restarted.
  write(path.join(codex.root,'codex-reset-answer.json'),JSON.stringify({outcome:'unknown'}));
  const confirm=offer.json.data.confirm;
  const unknown=await post({row,confirm});
  assert.equal(unknown.status,200,unknown.text);
  assert.equal(unknown.json.data.outcome,'unknown');assert.match(unknown.json.data.message,/may have been used/);
  const first=codex.sent('account/rateLimitResetCredit/consume');
  assert.equal(first.length,1);
  assert.equal(first[0].params.creditId,'soon');
  await codex.stop();
  listener=await codex.start();
  const retry=await post({row});assert.equal(retry.status,200,retry.text);assert.notEqual(retry.json.data.confirm,confirm);
  const again=await post({row,confirm:retry.json.data.confirm});
  assert.equal(again.status,200,again.text);
  assert.equal(again.json.data.outcome,'reset');
  const twice=codex.sent('account/rateLimitResetCredit/consume');
  assert.equal(twice.length,2);
  assert.deepEqual(twice[1].params,twice[0].params);
  const done=await post({row,confirm});
  assert.equal(done.json.data.outcome,'reset');
  assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,2);
  // A second offer for the old account must not spend from a newly signed in one.
  const old=await post({row});
  assert.equal(old.status,200,old.text);
  write(auth,JSON.stringify({tokens:{access_token:makeAuth('other'),account_id:'other'}}));
  const refused=await post({row,confirm:old.json.data.confirm});
  assert.notEqual(refused.json?.data?.outcome,'reset');
  assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,2);
});

test('an agent has to ask before spending a reset, and Always Allow is account-specific (Rust reader)',async t=>{
  const codex=await scriptedCodex();
  t.after(()=>codex.close());
  const jwt=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:'fixture',chatgpt_user_id:'fixture-user'}})).toString('base64url'),'fixture'].join('.');
  write(path.join(codex.root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:jwt,account_id:'fixture'}}));
  const reset=Math.floor(Date.now()/1000)+7200;
  write(path.join(codex.root,'codex-limits.json'),JSON.stringify({accountId:'fixture',rateLimits:{planType:'plus',primary:{usedPercent:100,windowDurationMins:300,resetsAt:reset}},rateLimitResetCredits:{availableCount:2,credits:[{id:'late',status:'available',expiresAt:reset+7200},{id:'soon',status:'available',expiresAt:reset+3600}]}}));
  const session='ses_resetask';
  codex.seed(session,{directory:codex.root});
  const listener=await codex.start();
  const base='kuvo/agents/api/kuvo/limits';
  const refresh=await request(listener,'POST',base+'/refresh',{});
  assert.equal(refresh.status,200,refresh.text);
  const row=await until(async()=>{
    const reply=await request(listener,'GET',base);
    return !reply.json.data.refreshPending&&reply.json.data.rows.find(r=>r.provider==='codex-cli'&&r.extras?.some(e=>e.kind==='resets'));
  },'The Codex reset inventory did not arrive');
  const tool=(name,args={})=>request(listener,'POST','kuvo/agent-tools',{name,arguments:args,session},undefined,20000);
  const limits=await tool('plan_limits');
  assert.match(limits.json.text,/rate-limit resets: 2 available/);
  const ask=async(answer,why)=>{
    // It asks and returns: nothing is spent, and the answer comes later.
    const asked=await tool('use_limit_reset',{account:row.id,why});
    assert.equal(asked.json.isError,false,asked.text);
    const card=await until(async()=>{
      const reply=await request(listener,'GET','kuvo/work/asks');
      const list=reply.json.asks??reply.json.data??[];
      return list.find(a=>a.action==='resetLimits'&&a.reset?.row===row.id);
    },'The reset must ask the user');
    assert.equal(card.reset.count,2);
    assert.equal(card.folder,null);
    assert.match(card.words.title,/asks to use a reset/);
    assert.equal(card.why,undefined);
    const pending=await request(listener,'GET',`kuvo/sessions/${session}/asks`,undefined,{'x-kuvo-from':'app'});
    assert.equal(pending.json.asks.find(ask=>ask.id===card.id).shown.why,why);
    assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,0);
    const untrusted=await request(listener,'POST','kuvo/work/asks/'+card.id,{answer:'allow'},undefined,20000);
    assert.equal(untrusted.status,403,untrusted.text);
    assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,0);
    const answered=await request(listener,'POST','kuvo/work/asks/'+card.id,{answer},{'x-kuvo-from':'app'},20000);
    assert.equal(answered.status,200,answered.text);
    return answered;
  };
  const denied=await ask('deny','Finish the test before the release.');
  assert.equal(denied.json.isError,true);
  assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,0);
  const allowed=await ask('always');
  assert.equal(allowed.json.isError,false,allowed.text);
  assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,1);
  const snapshot=await request(listener,'GET',base);
  assert.equal(snapshot.json.data.rows.find(r=>r.id===row.id).extras.find(e=>e.kind==='resets').agents,true);
  const off=await request(listener,'PUT',base+'/reset/always',{row:row.id,always:false});
  assert.equal(off.status,200,off.text);
  const offered=await request(listener,'POST',base+'/reset',{row:row.id});
  assert.equal(offered.json.data.always,false);
  const unasked=await request(listener,'POST',base+'/reset',{row:row.id,confirm:offered.json.data.confirm,unasked:true});
  assert.equal(unasked.json.data.outcome,'failed');
  assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,1);
});

test('what a bot asks appears in another computer’s conversation asks, and can be answered, withdrawn or expired', {timeout:90000}, async t => {
  const { computer, leases, relay } = await bench(t);
  const main = await computer('Main', undefined, isolated);
  const other = await computer('Lab', undefined, folder => {
    const root = path.join(folder, 'account');
    const bin = standInCodex(root);
    const system = process.platform === 'win32' ? path.join(process.env.SystemRoot, 'System32') : '/usr/bin:/bin';
    return {...isolated(folder), CODEX_HOME:path.join(root,'.codex'), KUVO_CODEX_ROOT:root,
      PATH:[bin,system].join(path.delimiter)};
  });
  const mainListener=await main.start().ready();
  const primary = main.connect(mainListener);
  const setup = (await primary('GET','kuvo/setup')).json;
  const invite = await primary('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.setup),'Main must own its lease');
  const joined=await other.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  const session='ses_resetbot', bot='bot_reset';
  const folder=path.join(other.home,'bots',bot);
  write(path.join(folder,'bot.json'),JSON.stringify({kuvo:1,id:bot,name:'Reset bot',job:'',look:{color:'sky',shape:'gem',face:'happy'},created:'2026-10-01T09:00:00Z'}));
  write(path.join(folder,'session'),session);
  seedCodexSession(other.home,session,{directory:folder});
  const root=other.env.KUVO_CODEX_ROOT;
  const jwt=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:'fixture',chatgpt_user_id:'fixture-user'}})).toString('base64url'),'fixture'].join('.');
  write(path.join(root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:jwt,account_id:'fixture'}}));
  const reset=Math.floor(Date.now()/1000)+7200;
  write(path.join(root,'codex-limits.json'),JSON.stringify({accountId:'fixture',rateLimits:{planType:'plus',primary:{usedPercent:100,windowDurationMins:300,resetsAt:reset}},rateLimitResetCredits:{availableCount:2,credits:[{id:'late',status:'available',expiresAt:reset+7200},{id:'soon',status:'available',expiresAt:reset+3600}]}}));
  let resident=other.start();
  let local=other.connect(await resident.ready());
  const key=(await local('GET','kuvo/setup')).json.you.key;
  const app=await relayDesktop(t,relay,other,local,Buffer.alloc(32,109),432,'Main desktop',{pairOn:primary});
  const base='kuvo/agents/api/kuvo/limits';
  const refreshed=await local('POST',base+'/refresh',{});
  assert.equal(refreshed.status,200,refreshed.text);
  const row=await until(async()=>{
    const r=await local('GET',base);
    return !r.json.data.refreshPending&&r.json.data.rows.find(r=>r.provider==='codex-cli'&&r.extras?.some(e=>e.kind==='resets'));
  },'Reset inventory must arrive');
  const desktop={'x-kuvo-from':'app'};
  const asks='kuvo/sessions/'+session+'/asks';
  const far='kuvo/peer-session/'+key+'/'+session+'/asks';
  const tool=(extra={})=>local('POST','kuvo/agent-tools',{name:'use_limit_reset',arguments:{account:row.id,...extra},session},undefined,45000);
  await until(async()=>{const r=await primary('GET',far,undefined,desktop);return r.status===200;},'The remote conversation must be reachable');
  const events=await openLine(mainListener,'',far+'/events',desktop,85000);
  t.after(()=>events.close());
  assert.equal(events.status,200);
  const stream=events.frames();
  assert.deepEqual((await stream.next()).value.asks,[]);
  const nextCard=async(predicate)=>{
    for(;;){
      const frame=await stream.next();
      assert.equal(frame.done,false,'The remote asks stream must stay open');
      if(predicate(frame.value.asks))return frame.value.asks;
    }
  };
  const open=async()=>{
    const asked=await tool();
    assert.equal(asked.json.isError,false,asked.text);
    const posted=await nextCard(asks=>asks.some(a=>a.kind==='permission'&&a.title.includes('reset')));
    const card=await until(async()=>{
      const r=await primary('GET',far,undefined,desktop);
      return r.status===200&&r.json.asks.find(a=>a.kind==='permission'&&a.title.includes('reset'));
    },'Another computer must show the session reset ask');
    assert.equal(card.id,posted[0].id);
    assert.equal(card.session,session);
    assert.match(card.message,/Codex/i);
    assert.deepEqual(card.choices.map(c=>c.answer),['once','reject']);
    assert.equal(card.posted,true);
    return {card};
  };
  const answer=async(card,answer)=>{
    const r=await app.post(asks+'/'+card.id,{answer});
    assert.equal(r.status,200,r.text);
  };
  const gone=async(card)=>{
    await nextCard(asks=>!asks.some(a=>a.id===card.id));
    await until(async()=>{const r=await primary('GET',far,undefined,desktop);return r.status===200&&!r.json.asks.some(a=>a.id===card.id);},'The ask must leave the other computer');
    const late=await app.post(asks+'/'+card.id,{answer:'once'});
    assert.equal(late.status,404,late.text);
  };
  const denied=await open();
  await answer(denied.card,'reject');
  await gone(denied.card);
  const withdrawn=await open();
  assert.equal((await tool({account:'Codex',withdraw:true})).json.isError,false);
  await gone(withdrawn.card);
  const approved=await open();
  await answer(approved.card,'once');
  await gone(approved.card);
  const sent=()=>fs.readFileSync(path.join(root,'codex-heard.jsonl'),'utf8').split('\n').filter(Boolean).map(JSON.parse).filter(r=>r.message?.method==='account/rateLimitResetCredit/consume').length;
  await until(()=>sent()===1,'The allowed reset must be used');
  // A project, asked for here and allowed there, in the folder picked there.
  const wanted=await local('POST','kuvo/agent-tools',{name:'make_project',arguments:{name:'Tide Pool'},session});
  assert.equal(wanted.json.isError,false,wanted.text);
  const project=(await nextCard(asks=>asks.some(a=>a.title.includes('Tide Pool'))))[0];
  assert.deepEqual([project.kind,project.posted],['permission',true]);
  const work=path.join(other.home,'..','Work');
  fs.mkdirSync(work,{recursive:true});
  const allowed=await app.post(asks+'/'+project.id,{answer:'once',folder:work});
  assert.equal(allowed.status,200,allowed.text);
  await gone(project);
  await until(()=>fs.existsSync(path.join(work,'tide-pool')),'The allowed project must be made on its own computer');
  events.close();
  await resident.stop();
  resident=other.start(boxBinary(),{KUVO_WORK_ASK_WAIT:'1000'});
  const localListener=await resident.ready();
  local=other.connect(localListener);
  const expiryEvents=await openLine(localListener,'',asks+'/events',desktop,15000);
  t.after(()=>expiryEvents.close());
  assert.equal(expiryEvents.status,200);
  const expiryStream=expiryEvents.frames();
  assert.deepEqual((await expiryStream.next()).value.asks,[]);
  assert.equal((await tool()).json.isError,false);
  const expiryCard=(await expiryStream.next()).value.asks[0];
  assert.ok(expiryCard.id);
  // A posted card can start waiting when the conversation goes idle before it expires.
  for (;;) {
    const frame=await expiryStream.next();
    assert.equal(frame.done,false);
    if (!frame.value.asks.length) break;
    assert.deepEqual(frame.value.asks.map(card=>card.id),[expiryCard.id]);
  }
  const late=await local('POST',asks+'/'+expiryCard.id,{answer:'once'},desktop);
  assert.equal(late.status,404,late.text);
  expiryEvents.close();
  assert.equal((await local('GET',asks)).json.asks.length,0);
  assert.equal(sent(),1);
});

test('a connected Helper menu displays fresh log rings without launching Codex (Rust reader)',async t=>{
  const codex=await scriptedCodex();
  t.after(()=>codex.close());
  const jwt=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:'fixture',chatgpt_user_id:'fixture-user'}})).toString('base64url'),'fixture'].join('.');
  write(path.join(codex.root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:jwt,account_id:'fixture'}}));
  const reset=Math.floor(Date.now()/1000)+7200;
  const log=path.join(codex.root,'.codex','sessions','rate-limits.jsonl');
  await seedCurrentCodex(codex,reset);
  const listener=await codex.start();
  assert.equal(codex.sent('account/rateLimits/read').length,0);
  const {openLine}=await import('./adapter.mjs');
  await queueReady((method,route)=>request(listener,method,route),'kuvo/box/at-work');
  const line=await openLine(listener,'','kuvo/box/at-work/events');
  try {
    assert.equal(line.status,200);
    write(log,JSON.stringify({timestamp:new Date().toISOString(),type:'event_msg',payload:{type:'token_count',rate_limits:{primary:{used_percent:43,window_minutes:300,resets_at:reset}}}})+'\n');
    for await(const frame of line.frames()) {
      if(frame.rings?.find(r=>r.service==='codex')?.short?.used===0.43)break;
    }
    const now=await request(listener,'GET','kuvo/agents/api/kuvo/limits');
    assert.equal(now.json.data.rows.find(r=>r.provider==='codex-cli').rings.short.used,0.43);
    assert.equal(codex.sent('account/rateLimits/read').length,0);
    assert.equal(codex.sent('initialize').length,0);
  } finally {line.close();}
});

test('reset routes refuse missing or unknown accounts without creating a spend (both boxes)',async t=>{
  const {computer}=await bench(t);
  const box=await computer('UnknownReset',undefined,isolated);
  const call=box.connect(await box.start().ready());
  const route='kuvo/agents/api/kuvo/limits/reset';
  const missing=await call('POST',route,{});
  assert.equal(missing.status,400,missing.text);
  assert.equal(missing.json.message,'Say which account (row).');
  const unknown=await call('POST',route,{row:'codex#unknown'});
  assert.equal(unknown.status,404,unknown.text);
  assert.equal(unknown.json.message,'No account of yours by that name.');
  const invalid=await call('PUT',route+'/always',{row:'codex#unknown'});
  assert.equal(invalid.status,400,invalid.text);
  assert.equal(invalid.json.message,'Say which account (row or provider), and always.');
});

test('Cursor and Antigravity read their own fixture accounts, the Antigravity switch on (Rust reader)',async t=>{
  const http=await import('node:http');
  const fs=await import('node:fs');
  const now=Date.now();
  const end=now+7*86400000;
  const access=['e30',Buffer.from(JSON.stringify({sub:'workos|cursor-fixture',exp:Math.floor(now/1000)+3600})).toString('base64url'),'fixture'].join('.');
  const jwt=['e30',Buffer.from(JSON.stringify({sub:'google-fixture'})).toString('base64url'),'fixture'].join('.');
  const requests=[];
  const bucket=(bucketId,remainingFraction,resetAt=end)=>({bucketId,remainingFraction,resetTime:new Date(resetAt).toISOString()});
  const replies={
    '/cursor/exchange':{accessToken:access},
    '/cursor/GetCurrentPeriodUsage':{enabled:true,billingCycleStart:now-10*86400000,billingCycleEnd:now+20*86400000,planUsage:{limit:10000,totalSpend:2000,totalPercentUsed:20,autoPercentUsed:12,apiPercentUsed:37},spendLimitUsage:{individualLimit:5000,individualUsed:1234}},
    '/cursor/GetPlanInfo':{planInfo:{planName:'pro'}},
    '/cursor/GetCreditGrantsBalance':{hasCreditGrants:true,totalCents:2000,usedCents:500},
    '/cursor/auth/stripe':{customerBalance:-200},
    '/cursor/GetSandUsageStatus':{usagePercent:8,currentPeriodStart:new Date(now).toISOString(),nextResetTimestampUtc:new Date(end).toISOString()},
  };
  const provider=http.createServer((req,res)=>{
    requests.push({url:req.url,auth:req.headers.authorization,cookie:req.headers.cookie});
    const body=replies[req.url];
    res.writeHead(body?200:404,{'Content-Type':'application/json'});res.end(JSON.stringify(body??{}));
  });
  await new Promise(resolve=>provider.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{provider.close(resolve);provider.closeAllConnections();}));
  const {computer}=await bench(t);
  const box=await computer('Standalone',undefined,folder=>{
    const env=antigravityOn(folder);
    const bin=path.join(folder,'bin');fs.mkdirSync(bin,{recursive:true});
    return {...env,PATH:[bin,process.platform==='win32'?path.join(process.env.SystemRoot,'System32'):'/usr/bin:/bin'].join(path.delimiter), KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+provider.address().port+'/'};
  });
  write(path.join(box.home,'agents','cursor','auth.json'),JSON.stringify({apiKey:'fixture-cursor'}));
  write(path.join(box.home,'agents','antigravity','profile','antigravity-acp','kuvo-sign-in.json'),JSON.stringify({id:'agy_fixture'}));
  const resident=box.start();
  const call=box.connect(await resident.ready());
  assert.equal(requests.length,0);
  const refresh=async()=>{
    const reply=await call('POST','kuvo/agents/api/kuvo/limits/refresh',{});
    assert.equal(reply.status,200,reply.text);
    return until(async()=>{
      const view=await call('GET','kuvo/agents/api/kuvo/limits');
      return !view.json.data.refreshPending&&view.json.data;
    },'Standalone plans did not settle');
  };
  const data=await refresh();
  const accounts=Object.fromEntries(data.accounts.map(a=>[a.provider,a]));
  assert.equal(accounts.cursor.plan,'Pro');
  assert.equal(accounts.cursor.windows.find(w=>w.id==='total').used,0.2);
  assert.deepEqual(accounts.cursor.balance,{left:17,unit:'usd'});
  assert.equal(accounts.cursor.windows.find(w=>w.id==='on_demand').amount.used,12.34);
  assert.equal(accounts.cursor.windows.find(w=>w.id==='grok_bot').used,0.08);
  // (Antigravity, signed in with agy, isn't running: nothing to read, nothing asked of Google.)
  assert.equal(accounts.antigravity.problem?.reason,'no-source');
  assert.ok(!requests.some(r=>r.url.startsWith('/antigravity/')),JSON.stringify(requests));
  assert.equal(data.refreshFailed,false);
  assert.equal(requests.find(r=>r.url==='/cursor/exchange').auth,'Bearer fixture-cursor');
  // Waking/focusing the app checks usage without asking Cursor's optional spend endpoints (325ec30242), but does read the
  // current plan name with the meter (116d670d3a).
  const callsBefore=requests.length;
  const attention=await call('POST','kuvo/agents/api/kuvo/limits/attention',{});
  assert.equal(attention.status,200,attention.text);
  const current=await until(async()=>{
    const data=(await call('GET','kuvo/agents/api/kuvo/limits')).json.data;
    return !data.refreshPending&&requests.length>callsBefore&&data;
  },'Passive attention read did not settle');
  assert.equal(current.rows.find(r=>r.provider==='cursor').rings.long.state,'fresh');
  assert.deepEqual(requests.slice(callsBefore).map(r=>r.url).sort(),['/cursor/GetCurrentPeriodUsage','/cursor/GetPlanInfo'].sort());
  // Signing out externally must withdraw the live rows without waiting for a provider fetch.
  fs.unlinkSync(path.join(box.home,'agents','cursor','auth.json'));
  fs.unlinkSync(path.join(box.home,'agents','antigravity','profile','antigravity-acp','kuvo-sign-in.json'));
  await until(()=>{
    const cache=JSON.parse(fs.readFileSync(path.join(box.home,'agents','usage','accepted-limits.json'),'utf8'));
    return !['cursor','antigravity'].some(id=>cache.entries[id]);
  },'Sign-out did not remove the retained limits while no client was reading');
  const signedOut=await call('GET','kuvo/agents/api/kuvo/limits');
  assert.equal(signedOut.status,200,signedOut.text);
  assert.deepEqual(signedOut.json.data.accounts,[]);
  assert.deepEqual(signedOut.json.data.rows,[]);
});

test('a Grok Build sign-in without a paid plan has no circle, and never a made-up total (Rust correction)',{timeout:120000},async t=>{
  const http=await import('node:http');
  const fs=await import('node:fs');
  const now=Date.now();
  const end=now+7*86400000;
  const access=['e30',Buffer.from(JSON.stringify({sub:'workos|cursor-free-fixture',exp:Math.floor(now/1000)+3600})).toString('base64url'),'fixture'].join('.');
  // Cursor's free plan: an allowance with nothing used, which once read as a plan with all of it left.
  const replies={
    '/cursor/exchange':{accessToken:access},
    '/cursor/GetCurrentPeriodUsage':{enabled:true,billingCycleStart:now-86400000,billingCycleEnd:end,planUsage:{limit:0,autoPercentUsed:0}},
    '/cursor/GetPlanInfo':{planInfo:{planName:'Free'}},
    '/cursor/GetSandUsageStatus':{usagePercent:0,currentPeriodStart:new Date(now).toISOString(),nextResetTimestampUtc:new Date(end).toISOString()},
  };
  const provider=http.createServer((req,res)=>{
    const body=replies[req.url];
    res.writeHead(body?200:404,{'Content-Type':'application/json'});res.end(JSON.stringify(body??{}));
  });
  await new Promise(resolve=>provider.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{provider.close(resolve);provider.closeAllConnections();}));
  const {computer,leases}=await bench(t);
  const box=await computer('No plan',undefined,folder=>{
    const env=isolated(folder);
    const bin=path.join(folder,'bin');fs.mkdirSync(bin,{recursive:true});
    return {...env,PATH:[bin,process.platform==='win32'?path.join(process.env.SystemRoot,'System32'):'/usr/bin:/bin'].join(path.delimiter),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+provider.address().port+'/'};
  });
  write(path.join(box.home,'agents','cursor','auth.json'),JSON.stringify({apiKey:'fixture-cursor'}));
  const {releasedStart}=await import('./adapter.mjs');
  let resident=box.start(undefined,releasedStart(box.home,box.env));
  let call=box.connect(await resident.ready());
  const refresh=async()=>{
    const reply=await call('POST','kuvo/agents/api/kuvo/limits/refresh',{});
    assert.equal(reply.status,200,reply.text);
    return until(async()=>{
      const view=await call('GET','kuvo/agents/api/kuvo/limits');
      return !view.json.data.refreshPending&&view.json.data;
    },'Standalone plans did not settle');
  };
  const viewer=await computer('Viewer',undefined,isolated);
  const setup=await call('GET','kuvo/setup');
  const invite=await call('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'Reader lease missing');
  const joined=await viewer.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  let viewerResident=viewer.start(undefined,releasedStart(viewer.home,viewer.env));
  let remote=viewer.connect(await viewerResident.ready());
  const remoteView=async()=> (await remote('GET','kuvo/agents/api/kuvo/limits')).json.data;
  const data=await refresh();
  const accounts=Object.fromEntries(data.accounts.map(a=>[a.provider,a]));
  // Still signed in (named in Accounts), with nothing to draw: no circle.
  assert.equal(accounts.cursor?.plan,'Free',JSON.stringify(data.accounts));
  assert.deepEqual(accounts.cursor.windows,[]);
  assert.deepEqual(data.rail.map(item=>item.key),[],JSON.stringify(data.rail));
  // A paid plan is drawn, with its name and its models' own shares, but no total it didn't give.
  replies['/cursor/GetPlanInfo']={planInfo:{planName:'pro'}};
  replies['/cursor/GetCurrentPeriodUsage']={enabled:true,billingCycleStart:now-86400000,billingCycleEnd:end,planUsage:{autoPercentUsed:30,apiPercentUsed:10}};
  const paid=await refresh();
  const after=Object.fromEntries(paid.accounts.map(a=>[a.provider,a]));
  assert.equal(after.cursor.plan,'Pro');
  assert.deepEqual(after.cursor.windows.filter(w=>w.id!=='grok_bot').map(w=>[w.id,w.used]),[['auto',0.3],['api',0.1]]);
  assert.deepEqual(paid.rail.map(item=>item.key),['cursor']);
  await until(async()=>{const d=await remoteView();return d.rail.some(r=>r.key==='cursor');},'Paid readings did not reach the viewer');
  await t.test('saved free readings are rejudged after restart',async()=>{
    await resident.stop();await viewerResident.stop();
    const file=path.join(box.home,'agents','usage','accepted-limits.json');
    const saved=JSON.parse(fs.readFileSync(file,'utf8'));
    const cursor=saved.entries.cursor;
    cursor.facts.plan='Free';delete cursor.facts.noAllowance;
    for(const trail of Object.values(cursor.trails)){
      trail.current.used=0;
      for(const sample of trail.samples)sample.used=0;
    }
    write(file,JSON.stringify(saved));
    // The receiving computer also kept the same pre-update readings.
    const peerFile=path.join(viewer.home,'agents','usage','accepted-limits-peers.json');
    const peers=JSON.parse(fs.readFileSync(peerFile,'utf8'));
    for(const peer of Object.values(peers.peers))for(const account of peer.accounts){
      if(account.service!=='cursor')continue;
      account.plan='Free';
      delete account.noAllowance;for(const window of account.windows)window.used=0;
      const oldKey=account.service+'#'+account.identity,newKey=oldKey+'/'+account.provider;
      // Simulate the previous cache on disk, whose trails were keyed by
      // account instead of the separate sign-in evidence.
      const trails=peer.trails[newKey]??peer.trails[oldKey]??{};
      delete peer.trails[newKey];peer.trails[oldKey]=trails;
      for(const trail of Object.values(trails)){
        trail.current.used=0;for(const sample of trail.samples)sample.used=0;
      }
    }
    // Stored group decisions must not revive a plan with no allowance.
    write(peerFile,JSON.stringify(peers));
    resident=box.start(undefined,releasedStart(box.home,box.env));call=box.connect(await resident.ready());
    viewerResident=viewer.start(undefined,releasedStart(viewer.home,viewer.env));remote=viewer.connect(await viewerResident.ready());
    for(const read of [()=>call('GET','kuvo/agents/api/kuvo/limits').then(r=>r.json.data),remoteView]){
      const d=await read();assert.deepEqual(d.rows.filter(r=>r.service==='cursor'),[]);
      assert.deepEqual(d.rail,[]);
    }
  });
  // Cursor can omit GetPlanInfo while returning zero plan allowance and placeholder percentages.
  // Its usage-summary still identifies the free membership.
  delete replies['/cursor/GetPlanInfo'];
  replies['/cursor/usage-summary']={membershipType:'free'};
  replies['/cursor/GetCurrentPeriodUsage']={enabled:true,billingCycleStart:now-86400000,billingCycleEnd:end,planUsage:{limit:0,totalPercentUsed:0,autoPercentUsed:0,apiPercentUsed:0}};
  const free=await refresh();
  assert.deepEqual(free.rows.filter(r=>r.service==='cursor'),[],'No-allowance accounts must not have plan rows');
  assert.deepEqual(free.rail,[]);
  await until(async()=>{const d=await remoteView();return !d.rows.some(r=>r.service==='cursor');},'Free plan rows remained on the receiving computer');
  // The hidden sign-in still belongs to the reader: a manual refresh from elsewhere can discover a purchase.
  const peerFile=path.join(viewer.home,'agents','usage','accepted-limits-peers.json');
  await until(()=>Object.values(JSON.parse(fs.readFileSync(peerFile,'utf8')).peers).some(p=>p.accounts.some(a=>a.service==='cursor'&&a.checked===free.accounts.find(a=>a.provider==='cursor').checked)), 'The free reading did not reach the viewer');
  replies['/cursor/GetPlanInfo']={planInfo:{planName:'pro'}};
  replies['/cursor/GetCurrentPeriodUsage']={enabled:true,billingCycleStart:now-86400000,billingCycleEnd:end,planUsage:{limit:1000,totalPercentUsed:10}};
  assert.equal((await remote('POST','kuvo/agents/api/kuvo/limits/refresh',{})).status,200);
  await until(async()=>{const d=await remoteView();return d.rows.some(r=>r.service==='cursor'&&r.rings.long?.used===.1);},'Manual refresh on the viewer did not discover paid plans',30000,100);
  await resident.stop();
});

test('Antigravity’s plan limits are off: a full refresh asks Google and a running Antigravity nothing, and shows none (Rust reader)',async t=>{
  const http=await import('node:http');
  const net=await import('node:net');
  const fs=await import('node:fs');
  const now=Date.now();
  const access=['e30',Buffer.from(JSON.stringify({sub:'workos|cursor-fixture',exp:Math.floor(now/1000)+3600})).toString('base64url'),'fixture'].join('.');
  const google=[],local=[];
  const replies={
    '/cursor/exchange':{accessToken:access},
    '/cursor/GetCurrentPeriodUsage':{enabled:true,billingCycleStart:now-10*86400000,billingCycleEnd:now+20*86400000,planUsage:{limit:10000,totalSpend:2000,totalPercentUsed:20}},
    '/cursor/GetPlanInfo':{planInfo:{planName:'pro'}},
  };
  // One stand-in for every Google endpoint (token, quota, models, tier) and Cursor's.
  const provider=http.createServer((req,res)=>{
    if(req.url.startsWith('/antigravity/'))google.push(req.url);
    const body=req.url.startsWith('/antigravity/')?{access_token:'fixture-renewed',expires_in:3600,groups:[]}:replies[req.url];
    res.writeHead(body?200:404,{'Content-Type':'application/json'});res.end(JSON.stringify(body??{}));
  });
  await new Promise(resolve=>provider.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{provider.close(resolve);provider.closeAllConnections();}));
  // A running Antigravity's own server, as the local reader would find it: any connection counts.
  const running=net.createServer(socket=>{local.push(socket.remoteAddress);socket.destroy();});
  await new Promise(resolve=>running.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>running.close(resolve)));
  const {computer}=await bench(t);
  const box=await computer('AntigravityOff',undefined,folder=>({...isolated(folder),KUVO_TEST_AG_PROC_ROOT:path.join(folder,'account','fixture-proc'),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+provider.address().port+'/'}));
  const profile=path.join(box.home,'agents','antigravity','profile');
  // An expired access token with a refresh token: a reader would renew it first.
  const token=path.join(profile,'antigravity-acp','acp_token.json');
  const saved=JSON.stringify({access_token:'fixture-expired',refresh_token:'fixture-refresh',expires_at:Math.floor(now/1000)-60,client_id:'fixture',client_secret:'fixture'});
  write(token,saved);
  write(path.join(profile,'antigravity-acp','kuvo-sign-in.json'),JSON.stringify({id:'fixture-local-sign-in'}));
  write(path.join(box.home,'agents','cursor','auth.json'),JSON.stringify({apiKey:'fixture-cursor'}));
  if(process.platform!=='win32'){
    const folder=path.join(box.env.KUVO_TEST_AG_PROC_ROOT,'102');
    write(path.join(folder,'cmdline'),'/bin/language_server\0--csrf_token\0fixture-csrf\0');
    write(path.join(folder,'environ'),'GEMINI_HOME='+profile+'\0');
    fs.mkdirSync(path.join(folder,'fd'),{recursive:true});
    fs.symlinkSync('socket:[102]',path.join(folder,'fd','5'));
    write(path.join(folder,'net','tcp'),'sl local_address rem_address st tx_queue tr tm->when retrnsmt uid timeout inode\n0: 0100007F:'+running.address().port.toString(16).padStart(4,'0')+' 00000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 102\n');
  }
  const resident=box.start();
  const call=box.connect(await resident.ready());
  const base='kuvo/agents/api/kuvo/limits';
  const refresh=async()=>{
    const reply=await call('POST',base+'/refresh',{});
    assert.equal(reply.status,200,reply.text);
    return until(async()=>{const view=await call('GET',base);return !view.json.data.refreshPending&&view.json.data.rows.some(r=>r.provider==='cursor')&&view.json.data;},'The refresh did not settle');
  };
  const data=await refresh();
  // A changed sign-in file is not followed for limits either.
  write(token,saved.replace('fixture-expired','fixture-changed'));
  const again=await refresh();
  for(const view of [data,again]){
    const said=JSON.stringify({accounts:view.accounts,rows:view.rows,rail:view.rail,services:view.services,notices:view.notices});
    assert.ok(!said.includes('antigravity'),said);
  }
  assert.equal(again.rows.find(r=>r.provider==='cursor').plan,'Pro','The other agents are still read');
  assert.deepEqual(google,[],'No Google endpoint is asked, not even to renew the token');
  assert.deepEqual(local,[],'The running Antigravity is not asked');
  assert.ok(!fs.existsSync(path.join(box.home,'agents','usage','antigravity')),'No refusal record is kept for it');
  await resident.stop();
});

test('engine credentials omit inactive keys, read the Z.ai alias, and distinguish ended subscriptions from lapsed sign-ins',async t=>{
  const fs=await import('node:fs');
  const http=await import('node:http');
  const {DatabaseSync}=await import('node:sqlite');
  const now=Date.now();
  const seen=[];
  const maker=http.createServer((req,res)=>{
    seen.push([req.url,req.headers.authorization]);
    const reply=req.url==='/zai' ? {data:{limits:[{type:'TOKENS_LIMIT',unit:3,number:5,percentage:12,nextResetTime:now+7200000}]}} : {type:'error',error:{type:'EntitlementError',message:'No active subscription'}};
    res.writeHead(req.url==='/zai'?200:403,{'Content-Type':'application/json'});res.end(JSON.stringify(reply));
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer}=await bench(t);
  const box=await computer('EngineAliases',undefined,folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  const folder=path.join(box.home,'data','opencode');fs.mkdirSync(folder,{recursive:true});
  const sqlite=path.join(folder,'opencode.db');
  let db=new DatabaseSync(sqlite);
  db.exec('CREATE TABLE credential(id TEXT,integration_id TEXT,value TEXT,active INTEGER,time_updated INTEGER)');
  const insert=db.prepare('INSERT INTO credential VALUES(?,?,?,?,?)');
  for(const [id,value,active] of [
    ['openai',{type:'api',key:'fixture-not-a-plan'},1],
    ['zai',{type:'api',key:'fixture-zai-alias'},1],
    ['zai-coding-plan',{type:'api',key:'fixture-inactive'},null],
    ['opencode-go',{type:'api',key:'fixture-no-go-plan'},1],
    ['xai',{type:'oauth',access:'fixture-expired',expires:now-1},1],
  ])insert.run(id,id,JSON.stringify(value),active,now);
  db.close();
  fs.unlinkSync(path.join(box.home,'run','engine.json'));
  const before=fs.readFileSync(sqlite);
  const call=box.connect(await box.start().ready());
  const refreshed=await call('POST','kuvo/agents/api/kuvo/limits/refresh',{});
  assert.equal(refreshed.status,200,refreshed.text);
  const data=await until(async()=>{
    const reply=await call('GET','kuvo/agents/api/kuvo/limits');
    return !reply.json.data.refreshPending&&reply.json.data;
  },'Engine credential read did not settle');
  const accounts=Object.fromEntries(data.accounts.map(a=>[a.provider,a]));
  assert.deepEqual(Object.keys(accounts).sort(),['opencode-go','xai','zai']);
  assert.equal(accounts['opencode-go'].problem.kind,'ended');
  assert.ok(!data.rail.some(item=>item.key==='opencode'));
  assert.equal(accounts.zai.service,'zai');
  assert.equal(accounts.zai.windows[0].used,0.12);
  assert.notEqual(data.rows.find(r=>r.provider==='zai').extras,null,'An account without extras still has a tool-readable row');
  const text=await call('POST','kuvo/agent-tools',{name:'plan_limits',arguments:{}});assert.equal(text.status,200,text.text);assert.match(text.json.text,/Z\.ai/);assert.match(text.json.text,/12% used/);
  assert.equal(accounts.xai.problem.kind,'expired');
  assert.deepEqual(seen.sort((a,b)=>a[0].localeCompare(b[0])),[['/opencodeGo','Bearer fixture-no-go-plan'],['/zai','Bearer fixture-zai-alias']]);
  assert.equal(data.refreshFailed,false);
  assert.deepEqual(fs.readFileSync(sqlite),before);
  assert.equal(box.engine.asked.filter(r=>r.path==='/api/credential').length,0);
});

test('an engine maker’s dated hold survives restart without fetching again',async t=>{
  const fs=await import('node:fs');
  const http=await import('node:http');
  const {DatabaseSync}=await import('node:sqlite');
  const now=Date.now(),untilAt=Math.floor((now+3600000)/1000)*1000;
  let reads=0;
  const maker=http.createServer((req,res)=>{
    reads++;
    res.writeHead(429,{'Content-Type':'application/json','Retry-After':new Date(untilAt).toUTCString()});res.end('{}');
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer}=await bench(t);
  const box=await computer('EngineHeld',undefined,folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  const folder=path.join(box.home,'data','opencode');fs.mkdirSync(folder,{recursive:true});
  const db=new DatabaseSync(path.join(folder,'opencode.db'));
  db.exec('CREATE TABLE credential(id TEXT,integration_id TEXT,value TEXT,active INTEGER,time_updated INTEGER)');
  db.prepare('INSERT INTO credential VALUES(?,?,?,?,?)').run('one','openrouter',JSON.stringify({type:'api',key:'fixture-held'}),1,now);db.close();
  fs.unlinkSync(path.join(box.home,'run','engine.json'));
  let resident=box.start(),call=box.connect(await resident.ready());
  const refresh=async()=>{
    const reply=await call('POST','kuvo/agents/api/kuvo/limits/refresh',{});
    assert.equal(reply.status,200,reply.text);
    return until(async()=>{const view=await call('GET','kuvo/agents/api/kuvo/limits');return !view.json.data.refreshPending&&view.json.data;},'Engine hold did not settle');
  };
  let data=await refresh();
  assert.equal(data.accounts.find(a=>a.provider==='openrouter').problem.kind,'rate-limited');
  assert.equal(data.accounts.find(a=>a.provider==='openrouter').problem.until,untilAt);
  assert.equal(reads,1);
  await resident.stop();resident=box.start();call=box.connect(await resident.ready());
  data=await refresh();
  assert.equal(data.accounts.find(a=>a.provider==='openrouter').problem.until,untilAt);
  assert.equal(reads,1);
});

async function engineQuotaFixture(t,name,respond,credentials) {
  const http=await import('node:http');
  const seen=[];
  const maker=http.createServer((req,res)=>{
    seen.push({path:req.url,auth:req.headers.authorization});
    const reply=respond(req);
    const send=()=>{res.writeHead(reply.status??200,{'Content-Type':'application/json',...reply.headers});
    res.end(JSON.stringify(reply.body??{}));};
    if(reply.wait)reply.wait.then(send);else if(reply.delay)setTimeout(send,reply.delay);else send();
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer}=await bench(t);
  const box=await computer(name,undefined,folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  setEngineCredentials(box,credentials);
  const resident=box.start(),listener=await resident.ready(),call=box.connect(listener);
  const refresh=async()=>{
    const result=await call('POST','kuvo/agents/api/kuvo/limits/refresh',{});
    assert.equal(result.status,200,result.text);
    return until(async()=>{const reply=await call('GET','kuvo/agents/api/kuvo/limits');return !reply.json.data.refreshPending&&reply.json.data;},'Engine provider refresh did not settle');
  };
  return {box,seen,refresh,call,listener,resident};
}
const engineSign=(integrationID,value)=>({integrationID,active:true,value});

test('OpenRouter spend periods end at the UTC day, Monday and month boundaries, with no fabricated zero',async t=>{
  let complete=true;
  const now=Date.now(),today=new Date(now);today.setUTCHours(0,0,0,0);
  const week=new Date(today);week.setUTCDate(week.getUTCDate()+7-((week.getUTCDay()+6)%7));
  const month=new Date(today);month.setUTCDate(1);month.setUTCMonth(month.getUTCMonth()+1);
  const {refresh}=await engineQuotaFixture(t,'RouterPeriods',req=>({body:req.url==='/openrouterKey'?{data:complete?{limit:null,usage_daily:1.84,usage_weekly:9.2,usage_monthly:31.75,is_free_tier:false}:{limit:10,usage:2}}:{data:{total_credits:50,total_usage:42.3}}}),[engineSign('openrouter',{type:'api',key:'fixture-router'})]);
  let account=(await refresh()).accounts.find(a=>a.provider==='openrouter');
  assert.deepEqual(account.balance,{left:50-42.3,limit:50,unit:'usd'});
  assert.deepEqual(account.extras,[
    {kind:'spent',id:'today',name:'Today',amount:1.84,unit:'usd',resetsAt:today.getTime()+86400000},
    {kind:'spent',id:'week',name:'This Week',amount:9.2,unit:'usd',resetsAt:week.getTime()},
    {kind:'spent',id:'month',name:'This Month',amount:31.75,unit:'usd',resetsAt:month.getTime()},
  ]);
  complete=false;
  account=(await refresh()).accounts.find(a=>a.provider==='openrouter');
  assert.equal(account.extras,undefined);
});

test('Copilot organization credits ignore seat fees, retain usable answers through failure and stop on a GitHub hold',async t=>{
  let mode='hold';
  const sign=refresh=>engineSign('github-copilot',{type:'oauth',access:'short',refresh,expires:Date.now()-1000});
  const orgPrefix='/githubBilling/';
  const {box,refresh,seen,call}=await engineQuotaFixture(t,'CopilotOrg',req=>{
    if(req.url==='/copilot')return {body:{login:'fixture-admin',copilot_plan:'business',token_based_billing:true,quota_snapshots:{premium_interactions:{entitlement:0,remaining:0,percent_remaining:0}}}};
    if(req.url==='/githubOrgs')return {body:[{login:'member-only'},{login:'acme'}]};
    if(req.url.startsWith(orgPrefix+'member-only/'))return {status:403,headers:mode==='hold'?{'Retry-After':'60'}:{},body:{message:'Must have admin rights'}};
    if(req.url.startsWith(orgPrefix+'acme/')){
      if(mode==='failed')return {status:503};
      if(mode==='member')return {status:403};
      return {body:{usageItems:[
        {product:'Copilot',unitType:'ai-credits',grossQuantity:1200,netAmount:14.5},
        {product:'copilot',unitType:'AI-Units',grossQuantity:300,netAmount:0.5},
        {product:'Copilot',unitType:'user-months',grossQuantity:3,netAmount:57},
        {product:'Actions',unitType:'minutes',grossQuantity:900,netAmount:2},
      ]}};
    }
    return {status:404};
  },[sign('fixture-admin')]);
  let account=(await refresh()).accounts[0];
  assert.equal(account.extras,undefined);
  assert.deepEqual(seen.filter(r=>r.path.startsWith(orgPrefix)).map(r=>r.path.split('/')[2]),['member-only']);
  mode='allowed';
  account=(await refresh()).accounts[0];
  const expected=[{kind:'spent',id:'org_credits',name:'Org Credits',amount:1500,unit:'credits'},{kind:'spent',id:'org_spend',name:'Org Spend',amount:15,unit:'usd'}];
  assert.deepEqual(account.windows,[]);
  assert.deepEqual(account.extras,expected);
  assert.equal(seen.find(r=>r.path==='/githubOrgs').auth,'token fixture-admin');
  mode='failed';account=(await refresh()).accounts[0];assert.deepEqual(account.extras,expected);
  mode='member';setEngineCredentials(box,[sign('fixture-member')]);
  account=(await refresh()).accounts[0];
  assert.equal(account.plan,'Business');
  assert.equal(account.extras,undefined);
  setEngineCredentials(box,[]);
  const asked=seen.length;
  const signedOut=await call('GET','kuvo/agents/api/kuvo/limits');
  assert.ok(!signedOut.json.data.accounts.some(a=>a.provider==='github-copilot'));
  assert.equal(seen.length,asked,'Withdrawing a legacy engine sign-in requires no maker request');
});

test('a malformed SuperGrok answer retains the previous window, but an ended plan removes all rings',async t=>{
  let mode='active';
  const now=Date.now(),start=new Date(now-3*86400000).toISOString(),end=new Date(now+4*86400000).toISOString();
  const jwt=['e30',Buffer.from(JSON.stringify({sub:'fixture-grok'})).toString('base64url'),'fixture'].join('.');
  const {refresh}=await engineQuotaFixture(t,'GrokEnded',()=>mode==='team'?{status:412,body:{error:'No personal team'}}:({body:{config:mode==='active'?{currentPeriod:{start,end},creditUsagePercent:40}:mode==='malformed'?{current_period:{start,end},creditUsagePercent:20}:{isUnifiedBillingUser:true}}}),[engineSign('xai',{type:'oauth',access:jwt,expires:now+3600000})]);
  let data=await refresh();
  assert.equal(data.rows.find(r=>r.provider==='xai').rings.long.used,0.4);const completed=data.refreshCompletedAt;assert.ok(completed);
  mode='malformed';data=await refresh();
  assert.equal(data.accounts[0].problem.kind,'failed');
  assert.equal(data.rows.find(r=>r.provider==='xai').rings.long.used,0.4);
  mode='team';data=await refresh();
  assert.equal(data.accounts[0].problem.reason,'no-source');assert.deepEqual(data.accounts[0].windows,[]);assert.ok(!data.rail.some(r=>r.key==='grok'));
  mode='ended';data=await refresh();
  const row=data.rows.find(r=>r.provider==='xai');
  assert.equal(row.ended,true);
  assert.equal(row.problem.kind,'ended');
  assert.deepEqual(row.windows,[]);
  assert.deepEqual(row.rings,{});
  assert.equal(data.refreshFailed,false);assert.ok(data.refreshCompletedAt>=completed);
  assert.equal(row.usage.updatedAt,data.accounts[0].checked);assert.deepEqual(row.usage.meters,[]);
});

test('a turned-away engine OAuth sign-in waits for renewal of that credential, then reads the same account',async t=>{
  const fs=await import('node:fs');
  const http=await import('node:http');
  const {DatabaseSync}=await import('node:sqlite');
  const now=Date.now();
  const claim=Buffer.from(JSON.stringify({sub:'fixture-renewing-grok'})).toString('base64url');
  const sign=signature=>({type:'oauth',access:['e30',claim,signature].join('.'),expires:now+3600000});
  let allowed=false,reads=0,settings=0;
  const maker=http.createServer((req,res)=>{
    if(req.url==='/grokSettings'){
      settings++;res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify({subscription_tier_display:'SuperGrok'}));return;
    }
    reads++;
    const body=allowed?{config:{currentPeriod:{start:new Date(now-3*86400000).toISOString(),end:new Date(now+4*86400000).toISOString()},creditUsagePercent:37}}:{};
    res.writeHead(allowed?200:401,{'Content-Type':'application/json'});res.end(JSON.stringify(body));
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer}=await bench(t);
  const box=await computer('RenewedEngine',undefined,folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  const folder=path.join(box.home,'data','opencode');fs.mkdirSync(folder,{recursive:true});
  const sqlite=path.join(folder,'opencode.db');
  let db=new DatabaseSync(sqlite);db.exec('CREATE TABLE credential(id TEXT,integration_id TEXT,value TEXT,active INTEGER,time_updated INTEGER)');
  db.prepare('INSERT INTO credential VALUES(?,?,?,?,?)').run('one','xai',JSON.stringify(sign('old')),1,now);db.close();
  fs.unlinkSync(path.join(box.home,'run','engine.json'));
  const call=box.connect(await box.start().ready());
  const refresh=async()=>{
    const reply=await call('POST','kuvo/agents/api/kuvo/limits/refresh',{});
    assert.equal(reply.status,200,reply.text);
    return until(async()=>{const view=await call('GET','kuvo/agents/api/kuvo/limits');return !view.json.data.refreshPending&&view.json.data;},'Renewed engine plan did not settle');
  };
  let account=(await refresh()).accounts[0];
  assert.equal(account.problem.kind,'expired');
  const identity=account.identity;
  assert.ok(identity);
  account=(await refresh()).accounts[0];
  assert.equal(account.problem.kind,'expired');
  assert.equal(reads,1,'A refused OAuth credential must not be sent again unchanged');
  allowed=true;
  db=new DatabaseSync(sqlite);db.prepare('UPDATE credential SET value=?,time_updated=? WHERE id=?').run(JSON.stringify(sign('new')),now+1,'one');db.close();
  account=(await refresh()).accounts[0];
  assert.equal(account.identity,identity);
  assert.equal(account.problem,undefined);
  assert.equal(account.windows[0].used,0.37);
  assert.equal(reads,2);
  assert.equal(settings,1);
  assert.equal(account.plan,'SuperGrok');
});

test('a connected menu borrows a fresh account reading from another computer without asking the maker again',{timeout:120000},async t=>{
  const http=await import('node:http');
  const {openLine}=await import('./adapter.mjs');
  const now=Date.now(),reset=Math.floor(now/1000)+7200;
  const asked=[];
  const maker=http.createServer((req,res)=>{
    asked.push(req.headers.authorization);
    res.writeHead(200,{'Content-Type':'application/json'});
    res.end(JSON.stringify({plan_type:'plus',rate_limit:{primary_window:{used_percent:req.headers.authorization==='Bearer fixture-studio'?23:91,limit_window_seconds:18000,reset_at:reset}}}));
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer,leases}=await bench(t);
  const env=folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'});
  const studio=await computer('FreshStudio',undefined,env);
  const lab=await computer('FreshLab',undefined,env);
  const sign=access=>[{integrationID:'openai',active:true,value:{type:'oauth',access,expires:now+3600000,metadata:{accountID:'same-fresh-account'}}}];
  setEngineCredentials(studio,sign('fixture-studio'));
  const base='kuvo/agents/api/kuvo/limits';
  const main=studio.connect(await studio.start().ready());
  const read=await main('POST',base+'/refresh',{});
  assert.equal(read.status,200,read.text);
  const original=await until(async()=>{
    const answer=await main('GET',base);
    return answer.json.data.rows.find(r=>r.provider==='openai'&&r.rings.short?.used===0.23);
  },'Studio did not read the plan');
  assert.deepEqual(asked,['Bearer fixture-studio']);
  const setup=await main('GET','kuvo/setup');
  const invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'Studio did not claim its relay lease');
  const joined=await lab.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  setEngineCredentials(lab,sign('fixture-lab'));
  let resident=lab.start();
  const listener=await resident.ready();
  let call=lab.connect(listener);
  await until(async()=>{const data=(await call('GET',base)).json.data;return data.rows.find(r=>r.id===original.id)?.rings?.short?.used===0.23;},'Lab did not receive fresh peer evidence',30000,100);
  await queueReady((method,route)=>request(listener,method,route),'kuvo/box/at-work');
  const line=await openLine(listener,'','kuvo/box/at-work/events',{},30000);
  try{
    assert.equal(line.status,200);
    const borrowed=await until(async()=>{
      const data=(await call('GET',base)).json.data;
      return !data.refreshPending&&data.accounts.find(a=>a.provider==='openai'&&a.windows.length)&&data;
    },'Opening the menu did not admit the local holder',20000,100);
    assert.deepEqual(asked,['Bearer fixture-studio'],'A fresh peer reading replaces the passive maker request');
    const own=borrowed.accounts.find(a=>a.provider==='openai');
    assert.equal(own.windows[0].used,0.23);
    assert.equal(own.checked,undefined,'Borrowed numbers are not reported as a local maker read');
    const row=borrowed.rows.find(r=>r.id===original.id);
    assert.equal(row.rings.short.used,0.23);
    assert.equal(row.boxes.length,2);
    assert.equal(row.boxes.find(b=>b.here).checked,undefined);
    await until(async()=>{const data=(await main('GET',base)).json.data;return data.rows.find(r=>r.id===original.id)?.boxes.length===2;},'The borrower was not advertised as a current holder');
  }finally{line.close();}
  await resident.stop();resident=lab.start();call=lab.connect(await resident.ready());
  await until(async()=>{
    const view=(await call('GET',base)).json.data;
    const local=view.accounts.find(a=>a.provider==='openai');
    return local?.windows[0]?.used===0.23 && local.checked===undefined;
  },'The borrowed reading did not survive restart');
  setEngineCredentials(lab,[]);
  const signedOut=(await call('GET',base)).json.data;
  assert.ok(!signedOut.accounts.some(a=>a.provider==='openai'));
  assert.ok(signedOut.rows.find(r=>r.id===original.id)?.boxes.every(b=>!b.here));
  assert.deepEqual(asked,['Bearer fixture-studio'],'Borrowed history is not a sign-in');
});

test('a mixed provider refresh succeeds, and a wholly failed refresh retains its last successful completion',async t=>{
  let mode='good';
  const {refresh}=await engineQuotaFixture(t,'RefreshSuccess',req=>{
    if(req.url.startsWith('/openrouter')){
      if(mode!=='good')return {status:503};
      return {body:req.url==='/openrouterKey'?{data:{limit:10,usage:2}}:{data:{total_credits:50,total_usage:10}}};
    }
    if(mode==='failed')return {status:503};
    return {body:{data:{limits:[{type:'TOKENS_LIMIT',unit:3,number:5,percentage:12,nextResetTime:Date.now()+7200000}]}}};
  },[engineSign('openrouter',{type:'api',key:'fixture-router'}),engineSign('zai-coding-plan',{type:'api',key:'fixture-zai'})]);
  let data=await refresh();
  assert.equal(data.refreshFailed,false);
  const first=data.refreshCompletedAt;assert.ok(first);
  mode='mixed';data=await refresh();
  assert.equal(data.accounts.find(a=>a.provider==='openrouter').problem.kind,'failed');
  assert.equal(data.accounts.find(a=>a.provider==='zai-coding-plan').problem,undefined);
  assert.equal(data.refreshFailed,false,'A round with a real success is not a failed refresh');
  const latest=data.refreshCompletedAt;assert.ok(latest>=first);
  mode='failed';data=await refresh();
  assert.equal(data.refreshFailed,true);
  assert.equal(data.refreshCompletedAt,latest,'A failure must not make the old success look newer');
});

test('a slow maker keeps the previous ring while refresh is pending and publishes completion on the existing feed',async t=>{
  let slow=false, release;
  const waiting=new Promise(resolve=>{release=resolve;});
  const {refresh,call,listener,seen}=await engineQuotaFixture(t,'SlowRefresh',()=>({
    wait:slow?waiting:undefined,
    body:{data:{limits:[{type:'TOKENS_LIMIT',unit:3,number:5,percentage:slow?40:12,nextResetTime:Date.now()+7200000}]}}
  }),[engineSign('zai-coding-plan',{type:'api',key:'fixture-zai'})]);
  const first=await refresh();
  assert.equal(first.accounts[0].windows[0].used,0.12);
  const {openLine}=await import('./adapter.mjs');
  const base='kuvo/agents/api/kuvo/limits';
  const line=await openLine(listener,'',base+'/events',{},15000);
  try{
    assert.equal(line.status,200);
    // Opening the feed may start its own passive round independently of the
    // manual one. Let that settle before holding the next maker response.
    await until(async()=>seen.length>=2&&!(await call('GET',base)).json.data.refreshPending,'The feed did not finish its independent passive read');
    assert.equal((await call('GET',base)).json.data.accounts[0].windows[0].used,.12);
    slow=true;
    const pending=await call('POST',base+'/refresh',{});
    assert.equal(pending.status,200,pending.text);
    assert.equal(pending.json.data.refreshPending,true);
    assert.equal(pending.json.data.accounts[0].windows[0].used,0.12);
    release();
    let completed;
    for await(const frame of line.frames()){
      if(!frame.changed)continue;
      const view=(await call('GET',base)).json.data;
      if(!view.refreshPending&&view.accounts[0]?.windows[0]?.used===0.4){completed=view;break;}
    }
    assert.ok(completed,'The limits feed did not announce the completed reading');
    assert.equal(completed.refreshFailed,false);
    assert.ok(completed.refreshCompletedAt>=first.refreshCompletedAt);
  }finally{release();line.close();}
});

test('Cursor exchanges only its own key, retries a refused access token once, and keeps a held request-based plan',async t=>{
  const http=await import('node:http');
  const fs=await import('node:fs');
  const now=Date.now(),day=86400000;
  let exchanges=0,fail=0,key='fixture-key',refuseKey=false;
  const access=()=>['e30',Buffer.from(JSON.stringify({sub:'auth0|fixture-cursor-user',exp:Math.floor(now/1000)+3600,sequence:exchanges})).toString('base64url'),'fixture'].join('.');
  const asked=[];
  const maker=http.createServer((req,res)=>{
    asked.push({path:req.url,auth:req.headers.authorization,cookie:req.headers.cookie});
    const send=(status,body,headers={})=>{res.writeHead(status,{'Content-Type':'application/json',...headers});res.end(JSON.stringify(body));};
    if(req.url==='/cursor/exchange'){assert.equal(req.headers.authorization,'Bearer '+key);exchanges++;if(refuseKey)send(401,{});else send(200,{accessToken:access()});return;}
    if(req.url==='/cursor/GetCurrentPeriodUsage'){
      if(fail){const code=fail;fail=0;send(code,{},code===429?{'Retry-After':'120'}:{});return;}
      assert.equal(req.headers.authorization,'Bearer '+access());send(200,{enabled:true,planUsage:{}});return;
    }
    if(req.url==='/cursor/GetPlanInfo'){send(200,{planInfo:{planName:'Enterprise'}});return;}
    if(req.url==='/cursor/usage-summary'){send(200,{billingCycleStart:new Date(now-day).toISOString(),billingCycleEnd:new Date(now+30*day).toISOString(),individualUsage:{onDemand:{limit:10000,used:2500}}});return;}
    if(req.url.startsWith('/cursor/usage?')){assert.equal(req.headers.cookie,'WorkosCursorSessionToken=fixture-cursor-user%3A%3A'+access());send(200,{'gpt-4':{numRequests:120,maxRequestUsage:500},startOfMonth:new Date(now-day).toISOString()});return;}
    if(req.url==='/cursor/GetSandUsageStatus'){send(200,{usagePercent:12,currentPeriodStart:new Date(now-day).toISOString(),nextResetTimestampUtc:new Date(now+6*day).toISOString()});return;}
    send(200,{});
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer}=await bench(t);
  const box=await computer('CursorRenewal',undefined,folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  const auth=path.join(box.home,'agents','cursor','auth.json');
  write(auth,JSON.stringify({apiKey:'fixture-key'}));
  let resident=box.start(),call=box.connect(await resident.ready());
  const base='kuvo/agents/api/kuvo/limits';
  const refresh=async()=>{
    const response=await call('POST',base+'/refresh',{});assert.equal(response.status,200,response.text);
    return until(async()=>{const response=await call('GET',base);const data=response.json.data;return !data.refreshPending&&data.accounts.find(a=>a.provider==='cursor');},'Cursor plan did not settle');
  };
  const first=await refresh();
  assert.equal(first.plan,'Enterprise');
  assert.deepEqual(first.windows.map(w=>[w.id,w.amount]),[['total',{used:120,limit:500,unit:'requests'}],['on_demand',{used:25,limit:100,unit:'usd'}],['grok_bot',undefined]]);
  assert.equal(exchanges,1);
  assert.equal(JSON.stringify(first).includes('fixture-cursor-user'),false);
  assert.equal(JSON.stringify(first).includes('fixture-key'),false);
  const readings=windows=>windows.map(({read,...window})=>window);
  const same=await refresh();assert.deepEqual(readings(same.windows),readings(first.windows));assert.equal(exchanges,1);
  fail=401;const renewed=await refresh();assert.deepEqual(readings(renewed.windows),readings(first.windows));assert.equal(exchanges,2);
  fail=429;const held=await refresh();
  assert.equal(held.problem.kind,'rate-limited');assert.ok(held.problem.until>=now+120000);
  assert.deepEqual(held.windows,renewed.windows);
  const sent=asked.length;
  await resident.stop();resident=box.start(undefined,{KUVO_TEST_CURSOR_HISTORY:'1'});call=box.connect(await resident.ready());
  const stillHeld=await refresh();assert.equal(stillHeld.problem.kind,'rate-limited');assert.deepEqual(stillHeld.windows,renewed.windows);
  assert.equal((await call('POST','kuvo/agents/api/kuvo/usage/refresh?zone=UTC',{})).status,200);
  assert.equal(asked.length,sent,'A held maker must not be called again after restart');
  fs.unlinkSync(auth);
  const signedOut=await call('GET',base);assert.ok(!signedOut.json.data.accounts.some(a=>a.provider==='cursor'));
  key='fixture-denied';refuseKey=true;write(auth,JSON.stringify({apiKey:key}));
  const turnedAway=await refresh();assert.equal(turnedAway.problem.kind,'expired');assert.deepEqual(turnedAway.windows,[]);
  const deniedSent=asked.length;
  assert.equal((await refresh()).problem.kind,'expired');assert.equal(asked.length,deniedSent);
  await resident.stop();resident=box.start(undefined,{KUVO_TEST_CURSOR_HISTORY:'1'});call=box.connect(await resident.ready());
  assert.equal((await refresh()).problem.kind,'expired');
  assert.equal((await call('POST','kuvo/agents/api/kuvo/usage/refresh?zone=UTC',{})).status,200);
  assert.equal(asked.length,deniedSent,'A refused key must not be sent again across restart');
  await resident.stop();key='fixture-renewed';refuseKey=false;write(auth,JSON.stringify({apiKey:key}));
  resident=box.start();call=box.connect(await resident.ready());
  const replacement=await refresh();assert.equal(replacement.problem,undefined);assert.deepEqual(readings(replacement.windows),readings(first.windows));
});

test('Cursor plan meters match the shared subscription, team, credit and Grok Bot corpus',async t=>{
  const {readFileSync}=await import('node:fs');
  const http=await import('node:http'),crypto=await import('node:crypto');
  const corpus=JSON.parse(readFileSync(new URL('../../box/test/fixtures/usage/cursor-plan-cases.json',import.meta.url),'utf8')).cases;
  const now=Date.now(),day=86400000,shift=Math.floor(now/day)*day+30*day-1764892800000;
  const summaryShift=Math.floor(now/day)*day+30*day-Date.parse('2026-12-01T00:00:00Z');
  const shiftedSummary=raw=>{
    const summary=structuredClone(raw??{});
    for(const key of ['billingCycleStart','billingCycleEnd','startOfMonth'])if(typeof summary[key]==='string'&&Number.isFinite(Date.parse(summary[key])))summary[key]=new Date(Date.parse(summary[key])+summaryShift).toISOString();
    return summary;
  };
  let current,serial=0,bot={};
  const maker=http.createServer((req,res)=>{
    const args=current.args;
    const send=data=>{res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify(data??{}));};
    if(req.url==='/cursor/exchange'){
      const access=['e30',Buffer.from(JSON.stringify({sub:'auth0|Cursor-Corpus-'+serial,exp:Math.floor(now/1000)+3600})).toString('base64url'),'fixture'].join('.');
      assert.equal(req.headers.authorization,'Bearer fixture-cursor-'+serial);send({accessToken:access});return;
    }
    if(req.url==='/cursor/GetCurrentPeriodUsage'){
      const usage=structuredClone(current.fn==='mapRequestBasedUsage'?{planUsage:{}}:args.usage??{planUsage:{}});
      for(const key of ['billingCycleStart','billingCycleEnd'])if(usage[key]!==undefined)usage[key]=Number(usage[key])+shift;
      send(usage);return;
    }
    if(req.url==='/cursor/GetPlanInfo'){if(args.planInfoUnavailable){res.writeHead(503);res.end('{}');return;}send({planInfo:{planName:args.planName}});return;}
    if(req.url==='/cursor/GetCreditGrantsBalance'){send(args.creditGrants);return;}
    if(req.url==='/cursor/auth/stripe'){send({customerBalance:-(args.stripeBalanceCents??0)});return;}
    if(req.url==='/cursor/usage-summary'){send(shiftedSummary(args.summary));return;}
    if(req.url.startsWith('/cursor/usage?')){send(shiftedSummary(current.fn==='mapRequestBasedUsage'?args.usage:args.requestUsage));return;}
    if(req.url==='/cursor/GetSandUsageStatus'){send(bot);return;}
    send({});
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer}=await bench(t);
  const box=await computer('CursorPlanCorpus',undefined,folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  const auth=path.join(box.home,'agents','cursor','auth.json');
  const call=box.connect(await box.start().ready());
  const base='kuvo/agents/api/kuvo/limits';
  const refresh=async()=>{
    write(auth,JSON.stringify({apiKey:'fixture-cursor-'+ ++serial}));
    assert.equal((await call('POST',base+'/refresh',{})).status,200);
    const reading=await until(async()=>{const result=(await call('GET',base)).json.data;return !result.refreshPending&&result.accounts.find(a=>a.provider==='cursor'&&a.checked);},'Cursor corpus reading did not settle: '+current.name);
    assert.equal(reading.identity,crypto.createHash('sha256').update('kuvo-code plan limits account v1\ncursor:cursor-corpus-'+serial).digest('hex').slice(0,16),current.name);
    return reading;
  };
  for(const each of corpus.filter(c=>c.fn==='mapUsage')){
    current=each;const reading=await refresh();const want=each.expected;
    if(want.error){
      assert.equal(reading.problem?.kind,each.args.usage.enabled===false?'ended':'failed',each.name);
      assert.deepEqual(reading.windows,[],each.name);continue;
    }
    assert.equal(reading.plan,want.plan,each.name);
    // Current OpenUsage gives bounded on-demand its actual billing-cycle
    // reset; the older shared corpus left this pair absent.
    const windows=want.lines.filter(l=>l.used!==undefined).map(l=>l.label==='On-demand'&&l.periodMs===null?{...l,resetsAt:Number(each.args.usage.billingCycleEnd),periodMs:Number(each.args.usage.billingCycleEnd)-Number(each.args.usage.billingCycleStart)}:l);
    assert.deepEqual(reading.windows.map(w=>w.name),windows.map(w=>w.label),each.name);
    for(const [i,line] of windows.entries()){
      const w=reading.windows[i];assert.equal(w.used,line.used/line.limit,each.name+': '+line.label);
      assert.deepEqual(w.amount??null,line.format==='dollars'?{used:line.used,limit:line.limit,unit:'usd'}:null,each.name);
      assert.equal(w.resetsAt,line.resetsAt===null?undefined:line.resetsAt+shift,each.name);
      assert.equal(w.minutes,line.periodMs===null?undefined:line.periodMs/60000,each.name);
    }
    const credits=want.lines.find(l=>l.label==='Credits');assert.deepEqual(reading.balance??null,credits?{left:credits.dollars,unit:'usd'}:null,each.name);
    const spend=want.lines.find(l=>l.label==='On-demand'&&l.dollars!==undefined);
    assert.deepEqual(reading.extras??[],spend?[{id:'on_demand',name:'On-demand',kind:'spent',amount:spend.dollars,unit:'usd',resetsAt:Number(each.args.usage.billingCycleEnd)+shift}]:[],each.name);
  }
  current=corpus.find(c=>c.fn==='mapUsage'&&!c.expected.error);
  for(const each of corpus.filter(c=>c.fn==='grokBot')){
    bot=structuredClone(each.args.usage);
    const botShift=Math.floor(now/day)*day+7*day-Date.parse('2026-11-17T00:00:00Z');
    for(const key of ['currentPeriodStart','nextResetTimestampUtc'])if(bot[key])bot[key]=new Date(Date.parse(bot[key])+botShift).toISOString();
    const reading=await refresh();const w=reading.windows.find(w=>w.id==='grok_bot');const want=each.expected.line;
    if(!want){assert.equal(w,undefined,each.name);continue;}
    assert.equal(w.name,want.label,each.name);assert.equal(w.used,want.used/want.limit,each.name);
    assert.equal(w.minutes,want.periodMs/60000,each.name);assert.equal(w.resetsAt,want.resetsAt===null?undefined:want.resetsAt+botShift,each.name);
  }
  bot={};
  for(const each of corpus.filter(c=>c.fn==='mapSummary'||c.fn==='mapRequestBasedUsage')){
    current=each;const reading=await refresh();const want=each.expected;
    if(want.error){assert.equal(reading.problem?.kind,'failed',each.name);assert.deepEqual(reading.windows,[],each.name);continue;}
    assert.equal(reading.plan,want.plan,each.name);
    // The route intentionally states request usage once under Total usage.
    const unique=want.lines.filter(l=>l.used!==undefined&&!(l.label==='Requests'&&want.lines.some(o=>o.label==='Total usage')));
    const windows=unique.map(l=>({...l,label:l.label==='Requests'?'Total usage':l.label}));
    assert.deepEqual(reading.windows.map(w=>w.name),windows.map(w=>w.label),each.name);
    for(const [i,line] of windows.entries()){
      const w=reading.windows[i];assert.equal(w.used,line.used/line.limit,each.name);
      const unit=line.format==='dollars'?'usd':line.format==='count:requests'?'requests':null;
      assert.deepEqual(w.amount??null,unit?{used:line.used,limit:line.limit,unit}:null,each.name);
      assert.equal(w.resetsAt,line.resetsAt===null?undefined:line.resetsAt+summaryShift,each.name);
      assert.equal(w.minutes,line.periodMs===null?undefined:line.periodMs/60000,each.name);
    }
    const spend=want.lines.find(l=>l.label==='On-demand'&&l.dollars!==undefined);
    assert.deepEqual(reading.extras??[],spend?[{id:'on_demand',name:'On-demand',kind:'spent',amount:spend.dollars,unit:'usd'}]:[],each.name);
  }
  for(const each of corpus.filter(c=>c.fn==='fallback')){
    current=each;const reading=await refresh();
    if(each.expected.message){
      assert.equal(reading.problem?.kind,'failed',each.name);
      assert.equal(reading.problem.message,each.expected.message,each.name);
      assert.deepEqual(reading.windows,[],each.name);
    }else{assert.equal(reading.problem,undefined,each.name);assert.ok(reading.windows.length>0,each.name);}
  }
  for(const each of corpus.filter(c=>c.fn==='reading')){
    current=each;const reading=await refresh();const want=each.expected;
    assert.equal(reading.plan,want.plan,each.name);
    assert.deepEqual(reading.windows.map(w=>({id:w.id,name:w.name,used:w.used,amount:w.amount??null})),want.windows,each.name);
    assert.deepEqual(reading.balance??null,want.balance,each.name);
    assert.deepEqual(reading.extras??[],want.extras.map(e=>e.resetsAt===undefined?e:{...e,resetsAt:e.resetsAt+shift}),each.name);
  }
  const append=corpus.find(c=>c.fn==='appendMissingOnDemand');
  current={name:append.name,fn:'appendMissingOnDemand',args:{...append.args,planName:'team',usage:{enabled:true,planUsage:{limit:5000,totalSpend:2500},spendLimitUsage:{limitType:'team'}}}};
  const added=await refresh(),wanted=append.expected.lines[0],on=added.windows.find(w=>w.id==='on_demand');
  assert.ok(on);assert.deepEqual(on.amount,{used:wanted.used,limit:wanted.limit,unit:'usd'});assert.equal(on.resetsAt,wanted.resetsAt+summaryShift);assert.equal(on.minutes,wanted.periodMs/60000);
  const names=corpus.find(c=>c.fn==='planNames');
  for(const [i,[planName,membership]] of names.args.pairs.entries()){
    current={name:'plan names '+i,fn:'planNames',args:{usage:{planUsage:{}},planName,summary:{membershipType:membership,billingCycleStart:'2026-11-01T00:00:00Z',billingCycleEnd:'2026-12-01T00:00:00Z'},requestUsage:{'gpt-4':{numRequests:10,maxRequestUsage:100},startOfMonth:'2026-11-01T00:00:00Z'}}};
    const reading=await refresh();assert.equal(reading.plan??null,names.expected.names[i].label,current.name);
  }

});

test('a corrupt saved ring cannot panic the resident or invent fresh usage',async t=>{
  const now=Date.now(),reset=Math.floor(now/1000)+7200;
  const {box,refresh,resident,seen}=await engineQuotaFixture(t,'CorruptRing',()=>({body:{plan_type:'plus',rate_limit:{primary_window:{used_percent:25,limit_window_seconds:18000,reset_at:reset}}}}),[engineSign('openai',{type:'oauth',access:'fixture-corrupt-ring',expires:now+3600000,metadata:{accountID:'fixture-account'}})]);
  assert.equal((await refresh()).rows[0].rings.short.used,0.25);
  await resident.stop();
  const fs=await import('node:fs');
  const file=path.join(box.home,'agents','usage','accepted-limits.json');
  const kept=JSON.parse(fs.readFileSync(file,'utf8'));
  kept.entries.openai.trails.primary.current.used=-0.25;
  write(file,JSON.stringify(kept));
  const call=box.connect(await box.start().ready());
  const reply=await call('GET','kuvo/agents/api/kuvo/limits');
  assert.equal(reply.status,200,reply.text);
  assert.ok(!reply.json.data.rows.find(r=>r.provider==='openai')?.rings.short,'Invalid kept evidence cannot look like a fresh 0% ring');
  assert.equal(seen.length,1,'Recovery did not call a maker on an idle startup');
});

test('usage settings converge part by part on three computers and survive an away computer’s return',{timeout:120000},async t=>{
  const {isDeepStrictEqual}=await import('node:util');
  const {computer,leases}=await bench(t);
  const air=await computer('UsageAir',undefined,isolated), pro=await computer('UsagePro',undefined,isolated), lab=await computer('UsageLab',undefined,isolated);
  const main=air.connect(await air.start().ready());
  const setup=await main('GET','kuvo/setup');
  const callFor=async box=>{
    const invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
    assert.equal(invite.status,201,invite.text);
    await until(()=>leases.leaseFor(setup.json.setup),'Air has no relay lease');
    const joined=await box.join(invite.json.code);assert.equal(joined.code,0,joined.log);
    const resident=box.start();return {resident,call:box.connect(await resident.ready())};
  };
  const get=async call=>{const response=await call('GET',route);assert.equal(response.status,200,response.text);return response.json.data;};
  const put=async (call,value)=>{const response=await call('PUT',route,value);assert.equal(response.status,200,response.text);return response.json.data;};
  const importSettings=async (call,value)=>{const response=await call('POST',route+'/import',value);assert.equal(response.status,200,response.text);return response.json.data;};
  const wait=async(call,expected)=>until(async()=>{const observed=await get(call);return Object.entries(expected).every(([key,value])=>isDeepStrictEqual(observed.settings[key],value))&&observed;},'Usage settings did not converge',30000,250);
  const layout=placed=>({placed,providerOrder:[],metricOrder:{},pinned:[],expanded:[],expandOnEnable:[],seeded:[]});
  const notifications={underTenPercent:true,healthyToClose:false,closeToRunningOut:false};
  const first={layout:layout(['claude.session','codex.weekly']),notifications};
  const imported=await importSettings(main,first);assert.deepEqual(imported.took.sort(),['layout','notifications']);
  const secondary=await callFor(pro),third=await callFor(lab);
  await wait(secondary.call,first);await wait(third.call,first);
  const ignored=await secondary.call('POST',route+'/import',{layout:layout(['codex.session'])});
  assert.equal(ignored.status,409,ignored.text);
  assert.equal(ignored.json.message,'Your main computer has these settings already.');
  const newNotices={...notifications,underTenPercent:false};
  assert.deepEqual((await put(secondary.call,{notifications:newNotices})).settings.notifications,newNotices,'a change from another computer is the main one’s by its answer');
  const modified={layout:first.layout,notifications:newNotices};
  await wait(main,modified);await wait(third.call,modified);
  const stale=(await get(third.call)).versions.layout;
  await third.resident.stop();
  const nextLayout=layout(['codex.weekly']);
  await put(main,{layout:nextLayout});
  const newer={layout:nextLayout,notifications:newNotices};
  await wait(secondary.call,newer);
  const returning=lab.start(),returnCall=lab.connect(await returning.ready());
  await wait(returnCall,newer);
  const rejected=await put(main,{layout:layout(['claude.session']),based:{layout:stale}});
  assert.deepEqual(rejected.stale,['layout']);assert.deepEqual(rejected.settings.layout,nextLayout);
  const finalLayout=layout(['claude.weekly']);await put(main,{layout:finalLayout});
  for(const call of [main,secondary.call,returnCall])await wait(call,{layout:finalLayout,notifications:newNotices});
  await returning.stop();const again=lab.connect(await lab.start().ready());
  await wait(again,{layout:finalLayout,notifications:newNotices});
});

test('older clients preserve newer usage cards and meters until a whole layout is explicitly changed',async t=>{
  const {computer}=await bench(t);
  const box=await computer('OldPanel',undefined,isolated);
  const call=box.connect(await box.start().ready());
  const layout=(placed,pinned=[])=>({placed,providerOrder:[],metricOrder:{},pinned,expanded:[],expandOnEnable:[],seeded:[]});
  const newer={...layout(['claude.session','grok.weekly'],['grok.weekly']),metricOrder:{claude:['claude.session'],grok:['grok.weekly']},providerOrder:['grok','claude','codex']};
  const providers={enabled:['claude','grok'],known:['claude','codex','grok']};
  const put=async value=>{const response=await call('PUT',route,value);assert.equal(response.status,200,response.text);return response.json.data.settings;};
  await put({layout:newer,providers});
  const knows={cards:['claude','codex'],meters:['claude.session','claude.weekly','codex.session','codex.weekly']};
  const older={...layout(['claude.session'],['codex.session']),metricOrder:{claude:['claude.session']},providerOrder:['claude','codex']};
  const kept=await put({layout:older,providers:{enabled:['claude'],known:['claude','codex']},knows});
  assert.deepEqual(kept.layout.placed,['claude.session','grok.weekly']);assert.deepEqual(kept.layout.pinned,['grok.weekly','codex.session']);
  assert.deepEqual(kept.layout.providerOrder,['grok','claude','codex']);assert.deepEqual(kept.layout.metricOrder.grok,['grok.weekly']);assert.deepEqual(kept.providers,providers);
  assert.deepEqual((await put({layout:older})).layout,older);
});

test('a future usage-preference format is refused rather than replaced by this resident',async t=>{
  const fs=await import('node:fs');
  const {computer}=await bench(t);const box=await computer('FuturePreferences',undefined,isolated);
  const file=path.join(box.home,'agents','usage','settings.json'),future=JSON.stringify({kuvo:2,units:{something:{data:['keep']}}});
  write(file,future);
  const call=box.connect(await box.start().ready());
  const read=await call('GET',route);assert.equal(read.status,409,read.text);
  const changed=await call('PUT',route,{totalSpend:{show:true}});assert.equal(changed.status,409,changed.text);
  assert.equal(fs.readFileSync(file,'utf8'),future);
});

test('a retained peer reading from a newer computer keeps its service and bounded extras across restart, and leaves with that computer',{timeout:90000},async t=>{
  const fs=await import('node:fs');const {computer,leases}=await bench(t);
  const primary=await computer('FuturePrimary',undefined,isolated),lab=await computer('FutureLab',undefined,isolated);
  let resident=primary.start(),call=primary.connect(await resident.ready());
  const setup=await call('GET','kuvo/setup');
  const invite=await call('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'Primary has no relay lease');
  const joined=await lab.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  const member=await until(async()=>{const reply=await call('GET','kuvo/setup');return reply.json.computers?.find(c=>c.name==='FutureLab');},'Joined computer was not admitted',30000,100);
  await resident.stop();
  // An older resident retained this file before either process can
  // learn today's roster. All account identifiers and readings are fixtures.
  const heard=Date.now()-30*60000,reset=Date.now()+3600000;
  const accounts=[{provider:'kimi',service:'kimi-code',identity:'abcdefabcdefabcd',windows:[{id:'week',used:.25,minutes:10080,read:heard,source:'usage',resetsAt:reset}],checked:heard,extras:[{kind:'spent',id:'on_demand',name:'On-demand',amount:43.21,unit:'usd',private:'not a meter'},{kind:'grants',id:'x',name:'X',amount:1,unit:'usd',nested:{not:'plain'}}]},{provider:'invalid',service:'Not A Name!',windows:[]}];
  const file=path.join(primary.home,'agents','limits-peers.json');
  fs.rmSync(path.join(primary.home,'agents','usage','accepted-limits-peers.json'),{force:true});
  write(file,JSON.stringify({peers:{[member.key]:{name:'FutureLab',heard,noticeSetup:setup.json.setup,accounts}}}));
  const start=async()=>{resident=primary.start();call=primary.connect(await resident.ready());};await start();
  const read=async()=>{const answer=await call('GET','kuvo/agents/api/kuvo/limits');assert.equal(answer.status,200,answer.text);return answer.json.data;};
  const kept=async()=>until(async()=>{const data=await read();return data.rows.find(row=>row.service==='kimi-code');},'A retained newer service did not reach the limits route',30000,250);
  const row=await kept();assert.equal(row.windows[0].used,.25);assert.ok(row.boxes.some(box=>box.name==='FutureLab'&&box.away));
  assert.deepEqual(row.extras,[{kind:'spent',id:'on_demand',name:'On-demand',amount:43.21,unit:'usd'},{kind:'grants',id:'x',name:'X',amount:1,unit:'usd'}]);
  assert.ok(!(await read()).rows.some(row=>row.service==='Not A Name!'));
  await resident.stop();await start();assert.deepEqual((await kept()).extras,row.extras);
  const removed=await call('DELETE','kuvo/computers/'+encodeURIComponent(member.key),{wipe:false},{'x-kuvo-from':'mac'});assert.equal(removed.status,200,removed.text);
  await until(async()=>!(await read()).rows.some(row=>row.service==='kimi-code'),'Removed computer retained a limits row',30000,250);
});

test('old fallback preferences count as a choice and survive a newer settings edit',async t=>{
  const {computer}=await bench(t);const box=await computer('OldFallback',undefined,isolated);
  const file=path.join(box.home,'agents','usage','settings.json');
  write(file,JSON.stringify({codex:{fallback:null}}));
  let resident=box.start(),call=box.connect(await resident.ready());

  const usage='kuvo/agents/api/kuvo/usage?zone=UTC';
  const read=async()=>{const result=await call('GET',route);assert.equal(result.status,200,result.text);return result.json.data;};
  const price=async()=>{const result=await call('GET',usage);assert.equal(result.status,200,result.text);return result.json.data.pricing.codex;};
  const before=await read();assert.deepEqual(before.settings,{codexFallback:null});assert.match(before.versions.codexFallback,/\/i$/);
  const choices=await price();assert.equal(choices.fallback,null);assert.equal(choices.chosen,true);assert.ok(choices.choices.length);
  const choice=choices.choices[0];
  const importing={codexFallback:choice,totalSpend:{show:true}};
  let imported=await call('POST',route+'/import',importing);
  // The authority seeds its kept file while handling the first save. A
  // client refreshes the newly accepted revision before submitting again.
  assert.equal(imported.status,200,imported.text);
  assert.deepEqual(imported.json.data.took,['totalSpend']);assert.equal(imported.json.data.settings.codexFallback,null);
  const changed=await call('PUT',route,{codexFallback:choice});assert.equal(changed.status,200,changed.text);
  assert.equal(changed.json.data.settings.codexFallback,choice);assert.equal((await price()).fallback,choice);
  await resident.stop();resident=box.start();call=box.connect(await resident.ready());
  assert.deepEqual((await read()).settings,{codexFallback:choice,totalSpend:{show:true}});
  assert.equal((await price()).chosen,true);
});

test('valid future preference parts survive an older client edit without making malformed parts visible',{timeout:120000},async t=>{
  const fs=await import('node:fs');
  const {computer,leases}=await bench(t);const box=await computer('FutureSettings',undefined,isolated);
  const file=path.join(box.home,'agents','usage','settings.json'),stamp={v:1000,by:'fixture'};
  const future={present:true,values:[1,'two']},notifications={underTenPercent:true,healthyToClose:false,closeToRunningOut:false,dailyDigest:true};
  write(file,JSON.stringify({kuvo:1,units:{theme:{value:future,stamp},notifications:{value:notifications,stamp},totalSpend:{value:{show:'not boolean'},stamp},providers:{value:{enabled:[]},stamp:{v:'not a version',by:'fixture'}}}}));
  let resident=box.start(),call=box.connect(await resident.ready());

  const get=async()=>{const result=await call('GET',route);assert.equal(result.status,200,result.text);return result.json.data;};
  const before=await get();assert.deepEqual(before.settings,{notifications});
  const stale=await call('PUT',route,{notifications:{underTenPercent:false,healthyToClose:false,closeToRunningOut:false},based:{notifications:null}});
  assert.equal(stale.status,200,stale.text);assert.deepEqual(stale.json.data.stale,['notifications']);
  const editing={notifications:{underTenPercent:false,healthyToClose:false,closeToRunningOut:false},based:{notifications:before.versions.notifications}};
  let changed=await call('PUT',route,editing);
  assert.equal(changed.status,200,changed.text);const wanted={...notifications,underTenPercent:false};
  assert.deepEqual(changed.json.data.settings,{notifications:wanted});
  // Accepted setup-wide state or the independent preferences file owns the units.
  const link=readSetup(path.join(box.home,'run','link.json'));
  const kept=link.shared?.setupUsageDisplay?.value??JSON.parse(fs.readFileSync(file,'utf8'));
  assert.deepEqual(kept.units.theme,{value:future,stamp});
  assert.equal(kept.units.totalSpend,undefined);assert.equal(kept.units.providers,undefined);
  await resident.stop();resident=box.start();call=box.connect(await resident.ready());
  assert.deepEqual((await get()).settings,{notifications:wanted});
  const setup=await call('GET','kuvo/setup');
  const invite=await call('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'The preference authority did not obtain its lease');
  const peer=await computer('FutureReader',undefined,isolated);
  const joined=await peer.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  const peerResident=peer.start(),peerCall=peer.connect(await peerResident.ready());
  await until(async()=>{
    const result=await peerCall('GET',route);return result.status===200&&result.json.data.settings.notifications?.dailyDigest===true;
  },'The returning computer did not receive accepted preferences',30000,250);
  const received=readSetup(path.join(peer.home,'run','link.json')).shared.setupUsageDisplay.value;
  assert.deepEqual(received.units.theme,{value:future,stamp});
  assert.deepEqual(received.units.notifications.value,wanted);
  assert.equal(received.units.totalSpend,undefined);assert.equal(received.units.providers,undefined);
});

test('a new setup does not adopt settings marked as belonging to another setup or no setup',async t=>{
  const {computer}=await bench(t);
  const notifications={underTenPercent:true,healthyToClose:false,closeToRunningOut:false};
  for(const [name,scope] of [['PreviouslyShared','set_previous'],['PreviouslyIndependent',null]]){
    const box=await computer(name,undefined,isolated);
    write(path.join(box.home,'agents','usage','settings.json'),JSON.stringify({kuvo:1,setup:scope,imported:true,units:{notifications:{value:notifications,stamp:{v:1000,by:'fixture'}}}}));
    const resident=box.start(),call=box.connect(await resident.ready());
    const setup=await call('GET','kuvo/setup');assert.notEqual(setup.json.setup,scope);
    const get=async()=>{const result=await call('GET',route);assert.equal(result.status,200,result.text);return result.json.data;};
    await until(async()=>{const value=await get();return value.imported===false&&Object.keys(value.settings).length===0;},'Other setup preferences became visible');
    const imported=await call('POST',route+'/import',{totalSpend:{show:true}});assert.equal(imported.status,200,imported.text);
    assert.deepEqual(imported.json.data.settings,{totalSpend:{show:true}});
  }
});

test('a temporarily unreadable setup record does not turn accepted preferences into an empty panel',async t=>{
  const fs=await import('node:fs');const {computer}=await bench(t);const box=await computer('RememberSettings',undefined,isolated);
  const call=box.connect(await box.start().ready());
  const changed=await call('PUT',route,{totalSpend:{show:true}});assert.equal(changed.status,200,changed.text);
  const file=path.join(box.home,'run','setup.head');
  const original=fs.readFileSync(file);
  assert.ok(readSetup(path.join(box.home,'run','link.json')).setup.id,'Setup owns the preference');
  try {
    // A file briefly replaced underneath a running resident does not mean
    // this computer left the setup or chose different settings.
    write(file,'{}');
    const reply=await call('GET',route);assert.equal(reply.status,200,reply.text);
    assert.deepEqual(reply.json.data.settings,{totalSpend:{show:true}});
    assert.deepEqual(reply.json.data.versions,changed.json.data.versions);
  } finally { write(file,original); }
});

test('an engine API key with no coding plan is omitted and an expired OAuth account is not contacted',async t=>{
  const {refresh,seen}=await engineQuotaFixture(t,'NoCodingPlan',req=>{
    assert.equal(req.url,'/zai');return {body:{success:false,msg:'No coding plan found for this key'}};
  },[engineSign('openai',{type:'api',key:'fixture-no-plan'}),engineSign('zai',{type:'api',key:'fixture-zai-no-plan'}),engineSign('xai',{type:'oauth',access:'fixture-old-oauth',expires:Date.now()-1000})]);
  const data=await refresh();assert.deepEqual(data.accounts.map(a=>[a.provider,a.problem?.kind]),[['xai','expired']]);
  assert.deepEqual(seen.map(r=>r.path),['/zai']);
});

test('old pace settings do not produce notices',t=>paceWarnings(t,false));
test('old shared pace settings do not produce notices',t=>paceWarnings(t,true));

async function paceWarnings(t,shared) {
  const crypto=await import('node:crypto');const codex=await scriptedCodex();t.after(()=>codex.close());
  const maker='fixture-paced-account',user='fixture-member',jwt=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:maker,chatgpt_user_id:user}})).toString('base64url'),'fixture'].join('.');
  write(path.join(codex.root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:jwt,account_id:maker}}));
  const identity=crypto.createHash('sha256').update('kuvo-code plan limits account v1\nchatgpt:'+maker+'/'+user).digest('hex').slice(0,16);
  const minute=60000,now=Date.now(),reset=Math.floor((now+140*minute)/1000)*1000,latest=now-20*minute;
  const windows=[{id:'primary',used:.14,minutes:300,resetsAt:reset,read:latest,source:'turn'}];
  write(path.join(codex.home,'agents','limits.json'),JSON.stringify({accounts:{'codex-cli':{identity,plan:'Plus',checked:latest,windows}},paces:{[`codex#${identity}|||300`]:{resetsAt:reset,samples:[{at:now-40*minute,used:.1},{at:now-30*minute,used:.12},{at:latest,used:.14}]}},holds:{}}));
  const listener=await codex.start(),id='ses_pace_warning';codex.seed(id);
  if (shared) {
    const call = (...args)=>request(listener,...args);
    const reply = await editUsage(call,'pace-warnings',(await usageView(call)).revision,{
      healthyToClose:'inKuvo',closeToRunningOut:'background',
    });
    assert.equal(reply.status,200,reply.text);
  } else {
    assert.equal((await request(listener,'PUT',route,{notifications:{healthyToClose:true,closeToRunningOut:true,underTenPercent:true}})).status,200);
  }
  const base='kuvo/agents/api/kuvo/limits';const answer=async()=>{const r=await request(listener,'GET',base);assert.equal(r.status,200,r.text);return r.json.data;};
  let count=0;const sample=async used=>{const label='pace '+ ++count;codex.script(label,[['account/rateLimits/updated',{rateLimits:{primary:{usedPercent:used,windowDurationMins:300,resetsAt:Math.floor(reset/1000)}}}]]);await codex.prompt(id,label);await codex.idles(id,count);return until(async()=>{const d=await answer();return d.rows.find(r=>r.provider==='codex-cli')?.rings?.short?.used===used/100&&d;},'The pace turn was not accepted');};
  assert.deepEqual((await answer()).notices,[]);
  for (const used of [28.5,33,80]) assert.deepEqual((await sample(used)).notices,[]);
}

test('a setup change invalidates kept warning decisions without removing its account readings',async t=>{
  const fs=await import('node:fs');const {sample,codex}=await noticeFixture(t);
  await sample(89);const crossed=await sample(91);const fact=crossed.notices.find(n=>n.milestone==='underTenPercent');assert.ok(fact);
  await codex.stop();
  const file=path.join(codex.home,'agents','usage','accepted-limits.json');const saved=JSON.parse(fs.readFileSync(file,'utf8'));
  // The retained account readings belong to this same sign-in, but their
  // warning decisions were made under the previous setup's directory.
  saved.notice_setup='set_previous';write(file,JSON.stringify(saved));
  write(path.join(codex.home,'agents','usage','accepted-limits-peers.json'),JSON.stringify({peers:{},groups:{},scope:'set_previous'}));
  const listener=await codex.start(),base='kuvo/agents/api/kuvo/limits';
  const data=await until(async()=>{const r=await request(listener,'GET',base);assert.equal(r.status,200,r.text);return r.json.data.rows.find(r=>r.provider==='codex-cli')?.rings?.short?.used===.91&&r.json.data;},'The account reading did not survive setup change');
  assert.ok(!data.notices.some(n=>n.id===fact.id),'A warning from the previous setup is still listed');
  assert.ok(!data.ownNotices.some(n=>n.id===fact.id));
});

// Usage-card presentation regressions use the same area and real limits route.
import "./usage-cards.test.mjs";
import "./usage-go-regression.test.mjs";
import "./usage-renewed.test.mjs";

test('OpenUsage-shaped Codex readings use explicit duration and the header only when the value is missing', async t=>{
  const at=Date.now(),reset=Math.floor(at/1000)+86400;
  const {refresh}=await engineQuotaFixture(t,'CodexSlots',()=>({
    headers:{'x-codex-primary-used-percent':'23','x-codex-secondary-used-percent':'90'},
    body:{plan_type:'plus',rate_limit:{
      primary_window:{limit_window_seconds:604800,reset_at:reset},
      secondary_window:{limit_window_seconds:18000,used_percent:17,reset_at:reset},
    }}
  }),[engineSign('openai',{type:'oauth',access:'fixture-slots',expires:at+3600000,metadata:{accountID:'fixture-account'}})]);
  const row=(await refresh()).rows.find(r=>r.provider==='openai');
  assert.deepEqual(row.windows.map(w=>[w.id,w.minutes,w.used]),[['primary',300,.17],['secondary',10080,.23]]);
  assert.equal(row.rings.short.used,.17);
  assert.equal(row.rings.long.used,.23);
});

test('OpenUsage-shaped Go rolling windows omit only the untouched full-period reset',async t=>{
  const at=Math.floor(Date.now()/1000)*1000,period=5*3600000;
  let percent=0,age=0;
  const {refresh}=await engineQuotaFixture(t,'GoRolling',()=>({
    headers:{Date:new Date(at).toUTCString()},
    body:{usage:{rolling:{percent,resetsAt:new Date(at+period-age).toISOString()},weekly:{percent:1,resetsAt:new Date(at+3*86400000).toISOString()},monthly:{percent:0,resetsAt:new Date(at+20*86400000).toISOString()}}}
  }),[engineSign('opencode-go',{type:'api',key:'fixture-rolling'})]);
  const rolling=async()=> (await refresh()).rows.find(r=>r.service==='opencode').windows.find(w=>w.id==='rolling');
  assert.equal((await rolling()).resetsAt,undefined);
  age=30000;
  assert.equal((await rolling()).resetsAt,at+period-age);
  percent=2;
  assert.equal((await rolling()).resetsAt,at+period-age);
});

const usageEdits = 'kuvo/data/edits';
async function usageView(call,kind='setupUsageNotices') {
  const reply = await call('GET', usageEdits + '?kind=' + kind, undefined, {'x-kuvo-from':'app'});
  assert.equal(reply.status, 200, reply.text);
  return reply.json;
}

function editUsage(call, operation, baseRevision, fields, kind='setupUsageNotices') {
  return call('POST', usageEdits, {ref:{kind}, operation, baseRevision, fields}, {'x-kuvo-from':'app'});
}

// A loopback maker and one account on both computers. Only the resident's
// journal is read, with no app connected to post a system notification.
async function sharedNoticeAccount(t) {
  const http = await import('node:http');
  const reset = Math.floor(Date.now()/1000)+7200;
  let used = 89;
  const maker = http.createServer((req,res)=>{
    res.writeHead(200,{'Content-Type':'application/json'});
    res.end(JSON.stringify({plan_type:'plus',rate_limit:{
      primary_window:{used_percent:used,limit_window_seconds:18000,reset_at:reset},
    }}));
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const env = folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'});
  const sign = box=>setEngineCredentials(box,[{integrationID:'openai',active:true,value:{
    type:'oauth',access:'fixture-token',expires:Date.now()+3600000,metadata:{accountID:'fixture-shared-notice'},
  }}]);
  const base = 'kuvo/agents/api/kuvo/limits';
  const refresh = async call=>{
    const reply = await call('POST',base+'/refresh',{});
    assert.equal(reply.status,200,reply.text);
    return until(async()=>{
      const {data} = (await call('GET',base)).json;
      return !data.refreshPending && data.rows.find(row=>row.provider==='openai')?.rings?.short?.used===used/100 && data;
    },'The maker reading did not settle',20000,100);
  };
  const cross = async (source,other)=>{
    await refresh(other);
    await refresh(source);
    const here = await until(async()=>{
      const {data} = (await source('GET',base)).json;
      const holders = data.rows.find(row=>row.provider==='openai')?.boxes;
      return holders?.length===2 && holders.find(box=>box.here).key;
    },'The account did not appear on both computers',30000,100);
    used = 92;
    const fact = (await refresh(source)).notices.find(n=>n.milestone==='underTenPercent');
    assert.equal(fact?.forwarder,here);
    const notice = await until(async()=>(await source('GET','kuvo/notices')).json.notices.find(n=>n.notice.data?.notice===fact.id),
      'The computer did not keep the bell-only warning');
    assert.equal(notice.notice.data.system,'0');
  };
  return {env,sign,cross};
}

test('shared usage notices keep each choice and the ring pin across an offline edit', {timeout:180000}, async t => {
  const {computer,leases} = await bench(t);
  const account = await sharedNoticeAccount(t);
  const a = await computer('UsageMain', undefined, account.env);
  const b = await computer('UsageMember', undefined, account.env);
  account.sign(a);
  let resident = a.start(), main = a.connect(await resident.ready());
  const notifications = {underTenPercent:false,healthyToClose:true,closeToRunningOut:false};
  const saved = await main('PUT',route,{notifications,totalSpend:{show:true}});
  assert.equal(saved.status,200,saved.text);
  const first = await editUsage(main,'usage-first',(await usageView(main)).revision,{
    underTenPercent:'inKuvo', healthyToClose:'never', closeToRunningOut:'background',
  });
  assert.equal(first.status,200,first.text);
  const setup = await main('GET','kuvo/setup');
  const invite = await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'Missing main lease');
  const joined = await b.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  account.sign(b);
  const member = b.connect(await b.start().ready());
  const before = await until(async()=>{
    const view = await usageView(member);
    return view.fields.underTenPercent === 'inKuvo' && view;
  },'The member did not receive the notice choices',75000,200);
  await account.cross(member,main);
  const pin = await editUsage(main,'usage-pin',(await usageView(main,'setupUsageDisplay')).revision,{ringPins:{codex:'fixture-account'}},'setupUsageDisplay');
  assert.equal(pin.status,200,pin.text);
  await resident.stop();
  const queued = await editUsage(member,'usage-quiet',before.revision,{underTenPercent:'never'});
  assert.equal(queued.status,202,queued.text);
  assert.equal(queued.json.status,'pending');
  assert.equal((await usageView(member)).fields.underTenPercent,'inKuvo');
  const receipt = async () => {
    const reply = await member('GET',usageEdits+'/'+queued.json.operation,undefined,{'x-kuvo-from':'app'});
    assert.equal(reply.status,200,reply.text);
    return reply.json.receipt.status;
  };
  resident = a.start();
  main = a.connect(await resident.ready());
  for (const [name,call] of [['main',main],['member',member]]) {
    const fields = await until(async()=>{
      const {fields} = await usageView(call);
      if (fields.underTenPercent !== 'never') return false;
      if (call === member) {
        const status = await receipt();
        if (status === 'pending') return false;
        assert.equal(status,'committed');
      }
      return fields;
    },async()=>`The offline edit did not settle on ${name} (member receipt: ${await receipt()})`,30000,100);
    assert.deepEqual((await usageView(call,'setupUsageDisplay')).fields,{notifications,totalSpend:{show:true},ringPins:{codex:'fixture-account'}});
    assert.deepEqual(fields,{
      underTenPercent:'never',healthyToClose:'never',closeToRunningOut:'background'});
    assert.deepEqual((await call('GET',route)).json.data.settings.notifications,notifications);
  }
  const clash = await editUsage(main,'usage-conflict',before.revision,{underTenPercent:'background'});
  assert.equal(clash.json.status,'choice',clash.text);
  assert.equal((await usageView(main)).fields.underTenPercent,'never');
});

test('shared usage notices suppress an old switch and deliver to the bell alone', async t => {
  const {sample,read,call} = await noticeFixture(t);
  const edit = async mode => {
    const reply = await editUsage(call,'usage-'+mode,(await usageView(call)).revision,{underTenPercent:mode});
    assert.equal(reply.status,200,reply.text);
  };
  await edit('never');
  await sample(89);
  assert.deepEqual((await sample(91)).notices,[]);
  await edit('inKuvo');
  const fact = (await sample(92)).notices.find(n=>n.milestone==='underTenPercent');
  assert.ok(fact);
  const notice = await until(async()=>(await read('kuvo/notices')).notices.find(n=>n.notice.data?.notice===fact.id),
    'The usage warning did not reach the bell');
  assert.equal(notice.notice.data.system,'0');
});

test('shared usage notices leave conflicting local switches alone through an older member’s update', {
  timeout:180000, skip:!process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN && 'Set KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.',
}, async t => {
  const {computer,leases} = await bench(t);
  const account = await sharedNoticeAccount(t);
  const a = await computer('LocalMain',undefined,account.env);
  const b = await computer('LocalMember',undefined,account.env);
  function local(box,on) {
    const value = {underTenPercent:on,healthyToClose:false,closeToRunningOut:false};
    write(path.join(box.home,'agents','usage','settings.json'),JSON.stringify({
      kuvo:1,units:{notifications:{value,stamp:{v:1,by:'fixture'}}},
    }));
    return value;
  }
  account.sign(a);
  const enabled = local(a,true);
  const main = a.connect(await a.start().ready());
  const setup = await main('GET','kuvo/setup');
  const invite = await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'Missing main lease');
  const joined = await b.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  account.sign(b);
  const disabled = local(b,false);
  const previous = b.start(boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN));
  const older = b.connect(await previous.ready());
  const legacy = async call => (await call('GET',route)).json.data.settings.notifications;
  assert.deepEqual(await legacy(older),disabled);
  const initial = await usageView(main);
  assert.deepEqual(initial.fields,{});
  const saved = await editUsage(main,'only-close',initial.revision,{healthyToClose:'background'});
  assert.equal(saved.status,200,saved.text);
  assert.deepEqual(await legacy(main),enabled);
  assert.deepEqual(await legacy(older),disabled);
  const bell = await editUsage(main,'bell-only',(await usageView(main)).revision,{underTenPercent:'inKuvo'});
  assert.equal(bell.status,200,bell.text);
  await account.cross(main,older);
  await previous.stop();
  const updated = b.connect(await b.start().ready());
  // The member can restart with the first edit on disk while the second is still on its way.
  const received = await until(async()=>{
    const {fields} = await usageView(updated);
    return 'healthyToClose' in fields && 'underTenPercent' in fields && fields;
  },'After updating, the member did not receive both notice choices',75000,200);
  assert.deepEqual(received,{healthyToClose:'background',underTenPercent:'inKuvo'});
  assert.deepEqual(await legacy(updated),disabled);
  assert.deepEqual(await legacy(main),enabled);
});
