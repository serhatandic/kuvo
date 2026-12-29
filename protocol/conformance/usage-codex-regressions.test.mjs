// Codex allowance provenance and account labels through the resident's actual routes.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { bench } from './bench.mjs';
import { boxBinary, isolatedEnv, request, until, write } from './adapter.mjs';
import { scriptedCodex, seedCodexAuth, standInCodex } from './codex.mjs';

const base = 'kuvo/agents/api/kuvo/limits';
const identity = account => createHash('sha256').update('kuvo-code plan limits account v1\nchatgpt:'+account+'/fixture-user').digest('hex').slice(0,16);
const sign = (folder, account) => {
  const token = ['e30', Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:account,chatgpt_user_id:'fixture-user'}})).toString('base64url'), 'fixture'].join('.');
  write(path.join(folder,'auth.json'), JSON.stringify({tokens:{access_token:token,account_id:account}}));
};
const limits = (used, reset) => ({rateLimits:{secondary:{usedPercent:used,windowDurationMins:10080,resetsAt:reset}}});
const rows = data => data.rows.filter(r => r.agent === 'codex');
const read = async call => {
  const answer = await call('GET',base);
  assert.equal(answer.status,200,answer.text);
  return answer.json.data;
};

// Refresh can return while the scan is still running. Wait for this version
// of the rollout before checking which quota windows the reader accepted.
async function refreshRollout(call, tokens) {
  const usage = 'kuvo/agents/api/kuvo/usage';
  const refresh = await call('POST',usage+'/refresh?zone=UTC',{});
  assert.equal(refresh.status,200,refresh.text);
  await until(async () => {
    const history = await call('GET',usage+'?zone=UTC');
    assert.equal(history.status,200,history.text);
    return history.json.data.rows.some(r=>r.provider==='codex-cli'&&r.days.some(d=>d.tokens===tokens));
  },'The Codex rollout with '+tokens+' tokens never appeared in usage history',30000,100);
}

test('a Codex renewal replaces the free monthly limit and cached models without a manual refresh', async t => {
  const codex = await scriptedCodex({signedIn:false});
  t.after(() => codex.close());
  const home = path.join(codex.root, '.codex');
  const signIn = planType => seedCodexAuth(home, {type:'chatgpt', email:'member@example.test', planType});
  const catalog = slug => JSON.stringify({models:[{slug, display_name:slug, visibility:'list'}]});
  const window = minutes => ({usedPercent:7, windowDurationMins:minutes, resetsAt:Math.floor(Date.now()/1000)+minutes*60});
  const report = snapshot => write(path.join(home, 'codex-limits.json'), JSON.stringify({rateLimits:snapshot}));
  signIn('free');
  write(path.join(home, 'models_cache.json'), catalog('free-model'));
  write(path.join(home, 'fixture-catalog.json'), catalog('free-model'));
  report({planType:'free', primary:window(43200)});
  const listener = await codex.start();
  const call = (method, route, body) => request(listener, method, route, body);
  const models = async () => {
    const answer = await request(listener, 'GET', 'kuvo/models/offered', undefined, {'x-kuvo-from':'app'});
    return answer.json.models.filter(m => m.providerID === 'codex-cli').map(m => m.id);
  };
  assert.equal((await call('POST', base+'/refresh', {})).status, 200);
  const free = await until(async () => {
    const row = rows(await read(call))[0];
    return row?.currentPlan === 'Free' && row;
  }, 'No free plan');
  assert.deepEqual(free.windows.map(w => w.minutes), [43200]);
  assert.deepEqual(await models(), ['free-model']);

  write(path.join(home, 'fixture-catalog.json'), catalog('paid-model'));
  report({primary:window(300), secondary:window(10080)}); // planType is optional here, account/read supplies it.
  signIn('plus');
  await until(() => codex.sent('account/rateLimits/read').length > 1, 'The sign-in did not trigger a limits read');
  const paid = await until(async () => {
    const row = rows(await read(call))[0];
    return row?.currentPlan === 'Plus' && row;
  }, 'The plan was not checked again');
  assert.deepEqual(paid.windows.map(w => w.minutes), [300, 10080]);
  assert.equal(paid.card.title, 'Codex · Plus · member@example.test');
  const tool = await call('POST', 'kuvo/agent-tools', {name:'plan_limits', arguments:{}});
  assert.match(tool.json.text, /weekly limit: 7% used/);
  assert.match(tool.json.text, /5-hour window: 7% used/);
  assert.doesNotMatch(tool.json.text, /monthly/i);
  await until(async () => (await models()).includes('paid-model'), 'The picker kept the free catalog');
  assert.deepEqual(await models(), ['paid-model']);

  // A new sign-in can have the same member and plan labels.
  const auth = path.join(home, 'auth.json');
  const next = JSON.parse(fs.readFileSync(auth));
  next.tokens.access_token += '2';
  write(path.join(home, 'fixture-catalog.json'), catalog('renewed-model'));
  write(auth, JSON.stringify(next));
  await until(async () => (await models()).includes('renewed-model'), 'The unchanged account label hid a new sign-in');
  assert.deepEqual(await models(), ['renewed-model']);
});

test('a complete Codex plan read replaces monthly turn data and refreshes models with unchanged credentials', async t => {
  const codex = await scriptedCodex();
  t.after(() => codex.close());
  const home = path.join(codex.root, '.codex');
  const catalog = slug => JSON.stringify({models:[{slug, display_name:slug, visibility:'list'}]});
  write(path.join(home, 'fixture-catalog.json'), catalog('gpt-test'));
  write(path.join(home, 'models_cache.json'), catalog('gpt-test'));
  const reset = Math.floor(Date.now()/1000)+86400;
  const report = rateLimits => write(path.join(home, 'codex-limits.json'), JSON.stringify({rateLimits}));
  const free = {planType:'free', primary:{usedPercent:2, windowDurationMins:43200, resetsAt:reset}};
  report(free);
  const listener = await codex.start();
  const call = (method, route, body) => request(listener, method, route, body);
  const refresh = async plan => {
    assert.equal((await call('POST', base+'/refresh', {})).status, 200);
    return until(async () => {
      const data = await read(call);
      const row = rows(data)[0];
      return !data.refreshPending && row?.currentPlan === plan && row;
    }, 'No reading for '+plan);
  };
  await refresh('Free');
  // A native log can be the last source for a window when a plan changes.
  // Use a priced model and different counts so each scan is visible in history.
  const log = async input => {
    const timestamp = new Date().toISOString();
    write(path.join(home, 'sessions', 'quota.jsonl'), [
      {type:'session_meta', timestamp, payload:{id:'fixture-month'}},
      {type:'turn_context', timestamp, payload:{model:'gpt-5'}},
      {type:'event_msg', timestamp, payload:{type:'token_count', info:{last_token_usage:{input_tokens:input,output_tokens:1,total_tokens:input+1}},
        rate_limits:{primary:{used_percent:3,window_minutes:43200,resets_at:reset}}}},
    ].map(JSON.stringify).join('\n')+'\n');
    await refreshRollout(call, input+1);
  };
  const windows = async () => rows(await read(call))[0].windows;
  await log(10);
  // The native reader commits the counts before it tells limits about the turn.
  await until(async () => (await windows())[0]?.source === 'turn', 'The monthly limit never came from the turn');
  write(path.join(home, 'fixture-catalog.json'), catalog('new-model'));
  report({planType:'pro', primary:{usedPercent:8, windowDurationMins:10080, resetsAt:reset}});
  const paid = await refresh('Pro');
  assert.deepEqual(paid.windows.map(w => w.minutes), [10080]);
  await log(20);
  assert.deepEqual((await windows()).map(w => w.minutes), [10080]);
  const offers = async id => {
    const reply = await request(listener, 'GET', 'kuvo/models/offered', undefined, {'x-kuvo-from':'app'});
    return reply.json.models.some(m => m.providerID === 'codex-cli' && m.id === id);
  };
  await until(() => offers('new-model'), 'The plan changed but the catalog did not');

  // The same plan can gain a window, without a new token or a new plan name.
  write(path.join(home, 'fixture-catalog.json'), catalog('expanded-model'));
  report({planType:'pro', primary:{usedPercent:4, windowDurationMins:300, resetsAt:reset},
    secondary:{usedPercent:8, windowDurationMins:10080, resetsAt:reset}});
  assert.deepEqual((await refresh('Pro')).windows.map(w => w.minutes), [300, 10080]);
  await until(() => offers('expanded-model'), 'The window set changed but the catalog did not');
});

test('Codex provenance: two accounts cannot share an unattributed native quota log', {timeout:60000}, async t => {
  const codex = await scriptedCodex({signedIn:false});
  t.after(() => codex.close());
  const own = path.join(codex.root,'.codex');
  const work = path.join(codex.home,'agents','codex','accounts','work');
  write(path.join(codex.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'codex',id:'work',label:'Prolite'}]));
  sign(own,'fixture-personal');
  sign(work,'fixture-work');
  const firstReset = Math.floor(Date.now()/1000)+7*86400;
  const realReset = Math.floor(Date.now()/1000)+2*86400;
  write(path.join(own,'codex-limits.json'),JSON.stringify(limits(1,firstReset-86400)));
  write(path.join(work,'codex-limits.json'),JSON.stringify(limits(78,realReset)));
  // Codex shadow homes share its sessions and archives. A rollout does not
  // state the maker account which supplied its quota snapshot.
  fs.mkdirSync(path.join(own,'sessions'),{recursive:true});
  fs.symlinkSync(path.join(own,'sessions'),path.join(work,'sessions'),process.platform==='win32'?'junction':'dir');
  const listener = await codex.start();
  const call = (method,route,body) => request(listener,method,route,body);
  await until(async () => rows(await read(call)).length===2,'Two Codex sign-ins were not admitted');
  const log = path.join(own,'sessions','rate-limits.jsonl');
  const at = new Date().toISOString();
  write(log,[
    {type:'session_meta',timestamp:at,payload:{id:'fixture-shared'}},
    {type:'turn_context',timestamp:at,payload:{model:'gpt-5'}},
    {type:'event_msg',timestamp:at,payload:{type:'token_count',info:{last_token_usage:{input_tokens:100,output_tokens:10,total_tokens:110}},rate_limits:{secondary:{used_percent:0,window_minutes:10080,resets_at:firstReset}}}},
  ].map(JSON.stringify).join('\n')+'\n');
  await refreshRollout(call, 110);
  const scanned = await read(call);
  assert.ok(!rows(scanned).some(r=>r.windows.some(w=>w.resetsAt===firstReset*1000)),JSON.stringify(rows(scanned)));
  assert.equal((await call('POST',base+'/refresh',{})).status,200);
  const settled = await until(async()=>{
    const data=await read(call);
    return !data.refreshPending && rows(data).every(r=>r.rings.long) && data;
  },'The actual maker readings were not acquired');
  const byIdentity = Object.fromEntries(rows(settled).map(r=>[r.identity,r]));
  const personal = byIdentity[identity('fixture-personal')], pro = byIdentity[identity('fixture-work')];
  assert.equal(personal.rings.long.used,.01);
  assert.equal(pro.rings.long.used,.78);
  assert.equal(pro.windows[0].resetsAt,realReset*1000);
  // The maker didn't supply a plan; Prolite is the user's label (116d670d3a).
  assert.equal(pro.card.title,'Codex · Plan not checked · Prolite');
  // (Two accounts: one ring, a row each.)
  const shared=settled.rail.filter(r=>r.key==='codex');
  assert.equal(shared.length,1);
  assert.equal(shared[0].count,2);
  assert.deepEqual([...shared[0].rows].sort(),rows(settled).map(r=>r.id).sort());
});

test('Codex provenance: a reading on a named account keeps its name even if another signed-in account has no reading', async t => {
  const codex = await scriptedCodex({signedIn:false});
  t.after(()=>codex.close());
  const own=path.join(codex.root,'.codex'),work=path.join(codex.home,'agents','codex','accounts','work');
  sign(own,'fixture-personal');
  sign(work,'fixture-work');
  write(path.join(codex.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'codex',id:'work'}]));
  const now=Date.now();
  write(path.join(codex.home,'agents','limits.json'),JSON.stringify({accounts:{'codex-cli':{identity:identity('fixture-personal'),plan:'Prolite',checked:now,next:now+600000,windows:[{id:'secondary',used:.78,minutes:10080,resetsAt:now+172800000,read:now,source:'usage'}]}},paces:{}}));
  const listener=await codex.start();
  const data=await read((method,route)=>request(listener,method,route));
  assert.equal(rows(data).length,2);
  const personal=rows(data).find(r=>r.identity===identity('fixture-personal'));
  const unread=rows(data).find(r=>r.identity===identity('fixture-work'));
  assert.equal(personal.provider,'codex-cli');
  assert.equal(personal.card.name,personal.plan);
  assert.equal(personal.rings.long.used,.78);
  assert.equal(unread.windows.length,0);
  assert.equal(unread.card.left,undefined);
  // Both sign-ins are choices, but only the one with a reading supplies the ring.
  const railed=data.rail.filter(r=>r.key==='codex');
  assert.equal(railed.length,1);
  const [rail]=railed;
  assert.deepEqual(rail.rows,[personal.id,unread.id]);
  assert.equal(rail.count,undefined);
  assert.equal(rail.ring,personal.id);
  assert.equal(rail.selected,personal.id);
});

test('Codex provenance: old peer mail without a maker identity cannot add a 100% circle', {timeout:90000}, async t => {
  const {computer,leases}=await bench(t);
  const isolated=folder=>{
    const env=isolatedEnv(folder),bin=standInCodex(env.HOME,{signedIn:false});
    return {...env,KUVO_TEST_PATH_ONLY:'1',KUVO_TEST_PRICE_FEEDS:'off',KUVO_CODEX_ROOT:env.HOME,CODEX_HOME:path.join(env.HOME,'.codex'),PATH:[bin,process.platform==='win32'?path.join(env.SystemRoot,'System32'):'/usr/bin:/bin'].join(path.delimiter)};
  };
  const primary=await computer('Mini',undefined,isolated),peer=await computer('MacBook',undefined,isolated);
  sign(path.join(primary.env.HOME,'.codex'),'fixture-work');
  const now=Date.now(),readAt=now-30*60000,reset=now+2*86400000;
  write(path.join(primary.home,'agents','limits.json'),JSON.stringify({accounts:{'codex-cli':{identity:identity('fixture-work'),plan:'Prolite',checked:readAt,next:now+600000,windows:[{id:'secondary',used:.78,minutes:10080,resetsAt:reset,read:readAt,source:'usage'}]}},paces:{}}));
  let resident=primary.start(),call=primary.connect(await resident.ready());
  const setup=await call('GET','kuvo/setup');
  const invite=await call('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'Mini lease missing');
  const joined=await peer.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  const member=await until(async()=>(await call('GET','kuvo/setup')).json.computers?.find(c=>c.name==='MacBook'),'MacBook not admitted');
  await resident.stop();
  const old={provider:'codex-cli',service:'codex',agent:'codex',account:'default',checked:readAt,windows:[{id:'secondary',used:0,minutes:10080,resetsAt:now+7*86400000,read:readAt,source:'usage'}]};
  fs.rmSync(path.join(primary.home,'agents','usage','accepted-limits-peers.json'),{force:true});
  write(path.join(primary.home,'agents','limits-peers.json'),JSON.stringify({peers:{[member.key]:{name:'MacBook',heard:readAt,noticeSetup:setup.json.setup,accounts:[old]}}}));
  resident=primary.start();call=primary.connect(await resident.ready());
  const data=await read(call);
  const codexRows=rows(data);
  assert.ok(codexRows.some(r=>r.identity===identity('fixture-work')&&r.rings.long?.used===.78),JSON.stringify(data));
  assert.ok(!codexRows.some(r=>!r.identity&&r.rings.long),JSON.stringify(codexRows));
  const railed=data.rail.filter(r=>r.key==='codex');
  assert.equal(railed.length,1);
  assert.equal(railed[0].rows.length,1);
});

test('Codex provenance: a fresh maker read and previous matching weekly evidence can correct a false empty peer window', {timeout:90000}, async t => {
  const {computer,leases}=await bench(t);
  const isolated=folder=>{
    const env=isolatedEnv(folder),bin=standInCodex(env.HOME,{signedIn:false});
    return {...env,KUVO_TEST_PATH_ONLY:'1',KUVO_TEST_PRICE_FEEDS:'off',KUVO_CODEX_ROOT:env.HOME,CODEX_HOME:path.join(env.HOME,'.codex'),PATH:[bin,process.platform==='win32'?path.join(env.SystemRoot,'System32'):'/usr/bin:/bin'].join(path.delimiter)};
  };
  const mini=await computer('FixtureMini',undefined,isolated);
  const laptop=await computer('FixtureLaptop',undefined,isolated);
  const server=await computer('FixtureServer',undefined,isolated);
  const maker='fixture-work', id=identity(maker);
  sign(path.join(mini.env.HOME,'.codex'),maker);
  const now=Date.now(), badRead=now-90*60000, badReset=badRead+7*86400000, goodRead=now-60000, goodReset=now+2*86400000;
  const weekly=(used,at,reset)=>({id:'secondary',used,minutes:10080,resetsAt:reset,read:at,source:'usage'});
  const own={identity:id,plan:'Prolite',checked:goodRead,next:now+600000,windows:[weekly(.78,goodRead,goodReset)]};
  write(path.join(mini.home,'agents','limits.json'),JSON.stringify({accounts:{'codex-cli':own},paces:{}}));
  let resident=mini.start(),call=mini.connect(await resident.ready());
  const setup=await call('GET','kuvo/setup');
  const join=async (computer,name)=>{
    const invite=await call('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
    assert.equal(invite.status,201,invite.text);
    await until(()=>leases.leaseFor(setup.json.setup),'Mini lease missing');
    const joined=await computer.join(invite.json.code);
    assert.equal(joined.code,0,joined.log);
    return until(async()=>(await call('GET','kuvo/setup')).json.computers?.find(c=>c.name===name),name+' not admitted');
  };
  const bad=await join(laptop,'FixtureLaptop'), good=await join(server,'FixtureServer');
  await resident.stop();
  const mail=(used,at,reset)=>({provider:'codex-cli',service:'codex',agent:'codex',account:'default',identity:id,plan:'Prolite',checked:at,windows:[weekly(used,at,reset)]});
  const peerAt=badRead-60*60000;
  // The server's earlier positive reading brackets the laptop's apparent
  // refill with Mini's fresh positive reading of the same active window.
  const raw={peers:{
    [bad.key]:{name:'FixtureLaptop',heard:badRead,noticeSetup:setup.json.setup,accounts:[mail(0,badRead,badReset)]},
    [good.key]:{name:'FixtureServer',heard:peerAt,noticeSetup:setup.json.setup,accounts:[mail(.76,peerAt,goodReset)]},
  }};
  fs.rmSync(path.join(mini.home,'agents','usage','accepted-limits-peers.json'),{force:true});
  write(path.join(mini.home,'agents','limits-peers.json'),JSON.stringify(raw));
  resident=mini.start();call=mini.connect(await resident.ready());
  const data=await read(call);
  const account=data.rows.find(r=>r.identity===id);
  assert.ok(account,JSON.stringify(data.rows));
  assert.equal(account.rings.long?.used,.78,JSON.stringify(account));
  assert.equal(account.rings.long?.resetsAt,goodReset);
  const railed=data.rail.filter(r=>r.key==='codex');
  assert.equal(railed.length,1);
  assert.equal(railed[0].rows.length,1);
});

for (const [name, drift] of [
  ['two computers show the fresh weekly reading instead of a stale empty week', false],
  ['two computers keep their weekly reset when the newer reading says one second earlier', true],
]) test('Codex usage: '+name, {timeout:90000}, async t => {
  const {computer,leases}=await bench(t);
  const isolated=folder=>{
    const env=isolatedEnv(folder),bin=standInCodex(env.HOME,{signedIn:false});
    return {...env,KUVO_TEST_PATH_ONLY:'1',KUVO_TEST_PRICE_FEEDS:'off',KUVO_CODEX_ROOT:env.HOME,CODEX_HOME:path.join(env.HOME,'.codex'),PATH:[bin,process.platform==='win32'?path.join(env.SystemRoot,'System32'):'/usr/bin:/bin'].join(path.delimiter)};
  };
  const peerBinary=process.env.KUVO_USAGE_PEER_BIN?boxBinary(process.env.KUVO_USAGE_PEER_BIN):undefined;
  const laptop=await computer('FixtureLaptop',undefined,isolated),mini=await computer('FixtureMini',peerBinary,isolated);
  const maker='fixture-work',id=identity(maker);
  const now=Date.now(),hour=3600000,freshReset=Math.floor((now+6.5*24*hour)/1000);
  const staleRead=now-(drift?3:26)*hour,staleReset=drift?freshReset+1:Math.floor((staleRead+7*24*hour)/1000);
  const before=drift?0.43:0, after=drift?0.54:0.18;
  const seed=(box,used,at,reset)=>{
    const folder=path.join(box.env.HOME,'.codex');
    sign(folder,maker);
    write(path.join(folder,'codex-limits.json'),JSON.stringify(limits(used*100,reset)));
    write(path.join(box.home,'agents','limits.json'),JSON.stringify({accounts:{'codex-cli':{identity:id,plan:'Prolite',checked:at,next:now+600000,windows:[{id:'secondary',used,minutes:10080,resetsAt:reset*1000,read:at,source:'usage'}]}},paces:{}}));
  };
  seed(laptop,before,staleRead,staleReset);
  seed(mini,after,now-1000,freshReset);
  const main=laptop.connect(await laptop.start().ready());
  const setup=await main('GET','kuvo/setup');
  assert.equal(rows(await read(main))[0].rings.long.used,before);
  const invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'Laptop lease missing');
  const joined=await mini.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  const other=mini.connect(await mini.start().ready());
  // With an older sender, only the current receiver has the new merge rule.
  for(const call of peerBinary?[main]:[main,other]){
    const row=await until(async()=>{const item=rows(await read(call)).find(r=>r.identity===id);return item?.boxes.length===2&&item;},'Both Codex accounts did not join');
    assert.equal(row.rings.long.used,after,JSON.stringify(row));
    assert.equal(row.rings.long.resetsAt,(drift&&call===main?staleReset:freshReset)*1000);
    assert.equal(Math.round(row.card.left*100),100-after*100);
    assert.equal(row.card.asOf,undefined);
    assert.equal(row.usage.meters[0].value,after*100+'%');
  }
});

test('Codex provenance: a retained unproven turn reading is withdrawn on upgrade with multiple accounts', async t=>{
  const codex=await scriptedCodex({signedIn:false});
  t.after(()=>codex.close());
  const own=path.join(codex.root,'.codex'),work=path.join(codex.home,'agents','codex','accounts','work');
  sign(own,'fixture-personal');sign(work,'fixture-work');
  write(path.join(codex.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'codex',id:'work',label:'Prolite'}]));
  const now=Date.now(),reset=Math.floor(now/1000)+172800;
  const stale={identity:identity('fixture-personal'),windows:[{id:'secondary',used:0,minutes:10080,resetsAt:now+7*86400000,read:now,source:'turn'}]};
  const good={identity:identity('fixture-work'),plan:'Prolite',checked:now,next:now+600000,windows:[{id:'secondary',used:.78,minutes:10080,resetsAt:reset*1000,read:now,source:'usage'}]};
  write(path.join(codex.home,'agents','limits.json'),JSON.stringify({accounts:{'codex-cli':stale,'codex-cli@work':good},paces:{}}));
  write(path.join(own,'codex-limits-refused'),'');
  let listener=await codex.start();
  const get=()=>read((method,route)=>request(listener,method,route));
  const check=async()=>{
    const data=await get();
    assert.equal(rows(data).find(r=>r.provider==='codex-cli').rings.long,undefined,JSON.stringify(rows(data)));
    assert.equal(rows(data).find(r=>r.provider==='codex-cli@work').rings.long.used,.78);
  };
  await check();
  await codex.stop();listener=await codex.start();
  await check();
});

test('Codex provenance: a previously accepted Rust log cannot represent one of two account homes after restart', async t=>{
  const codex=await scriptedCodex({signedIn:false});
  t.after(()=>codex.close());
  const own=path.join(codex.root,'.codex'),work=path.join(codex.home,'agents','codex','accounts','work');
  sign(own,'fixture-personal');
  let listener=await codex.start();
  const get=()=>read((method,route)=>request(listener,method,route));
  await until(async()=>rows(await get()).length===1,'Original sign-in was not admitted');
  const timestamp=new Date().toISOString(), reset=Math.floor(Date.now()/1000)+7*86400;
  write(path.join(own,'sessions','rate-limits.jsonl'),[
    {type:'session_meta',timestamp,payload:{id:'fixture-saved-log'}},
    {type:'turn_context',timestamp,payload:{model:'gpt-5'}},
    {type:'event_msg',timestamp,payload:{type:'token_count',info:{last_token_usage:{input_tokens:100,output_tokens:10,total_tokens:110}},rate_limits:{secondary:{used_percent:0,window_minutes:10080,resets_at:reset}}}}
  ].map(JSON.stringify).join('\n')+'\n');
  assert.equal((await request(listener,'POST','kuvo/agents/api/kuvo/usage/refresh?zone=UTC',{})).status,200);
  await until(async()=>rows(await get())[0]?.rings.long?.used===0,'Single-account log was not read');
  const kept=JSON.parse(fs.readFileSync(path.join(codex.home,'agents','usage','accepted-limits.json'),'utf8'));
  assert.equal(kept.entries['codex-cli'].trails.secondary.current.source,'turn');
  await codex.stop();
  sign(work,'fixture-work');
  write(path.join(codex.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'codex',id:'work',label:'Prolite'}]));
  write(path.join(own,'codex-limits-refused'),'');
  write(path.join(work,'codex-limits-refused'),'');
  listener=await codex.start();
  const data=await get();
  assert.equal(rows(data).length,2);
  assert.ok(!rows(data).some(r=>r.rings.long),JSON.stringify(rows(data)));
});

test('duplicate sign-ins on a peer cannot hide the latest maker reading', {timeout:90000}, async t => {
  const {computer,leases}=await bench(t);
  const isolated=folder=>{
    const env=isolatedEnv(folder),bin=standInCodex(env.HOME,{signedIn:false});
    return {...env,KUVO_TEST_PATH_ONLY:'1',KUVO_TEST_PRICE_FEEDS:'off',KUVO_CODEX_ROOT:env.HOME,CODEX_HOME:path.join(env.HOME,'.codex'),PATH:[bin,process.platform==='win32'?path.join(env.SystemRoot,'System32'):'/usr/bin:/bin'].join(path.delimiter)};
  };
  const mini=await computer('FixtureMini',undefined,isolated);
  const laptop=await computer('FixtureLaptop',undefined,isolated);
  const id=identity('fixture-work'),at=Date.now(),reset=at+2*86400000;
  sign(path.join(mini.env.HOME,'.codex'),'fixture-work');
  const weekly=(used,read)=>({id:'secondary',used,minutes:10080,resetsAt:reset,read,source:'usage'});
  write(path.join(mini.home,'agents','limits.json'),JSON.stringify({accounts:{'codex-cli':{identity:id,checked:at-5*60000,next:at+600000,windows:[weekly(.4,at-5*60000)]}},paces:{}}));
  let resident=mini.start(),call=mini.connect(await resident.ready());
  const setup=await call('GET','kuvo/setup');
  const invite=await call('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'Mini lease missing');
  const joined=await laptop.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  const peer=await until(async()=>(await call('GET','kuvo/setup')).json.computers?.find(c=>c.name==='FixtureLaptop'),'Laptop not admitted');
  // Seed two independent sign-ins to the same maker on the other computer.
  sign(path.join(laptop.env.HOME,'.codex'),'fixture-work');
  sign(path.join(laptop.home,'agents','codex','accounts','old'),'fixture-work');
  write(path.join(laptop.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'codex',id:'old'}]));
  const entry=(used,read)=>({identity:id,checked:read,next:at+600000,windows:[weekly(used,read)]});
  write(path.join(laptop.home,'agents','limits.json'),JSON.stringify({accounts:{'codex-cli':entry(.8,at),'codex-cli@old':entry(.3,at-10*60000)},paces:{}}));
  const other=laptop.connect(await laptop.start().ready());
  await until(async()=> (await read(other)).accounts.filter(a=>a.provider.startsWith('codex-cli')).length===2,'The two sign-ins were not admitted');
  const data=await until(async()=>{const d=await read(call);return rows(d).find(r=>r.identity===id)?.boxes.length===3&&d;},'Peer readings did not arrive');
  const row=rows(data).find(r=>r.identity===id);
  assert.equal(row.rings.long.used,.8,JSON.stringify(row));
  assert.equal(row.usage.meters[0].share,.8);
  assert.equal(data.rail.filter(r=>r.key==='codex').length,1);
});
