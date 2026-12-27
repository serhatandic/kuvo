import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { test } from 'node:test';
import { bench, setEngineCredentials } from './bench.mjs';
import { boxBinary, request, until, write, openLine, queueReady, serving } from './adapter.mjs';
import { scriptedCodex, standInCodex } from './codex.mjs';
import { route, unsaid, isolated, antigravityOn } from './usage-fixture.mjs';

test('each Claude account refreshes its own plan without passing tokens and keeps its last reading when the maker fails',async t=>{
  const {scriptedClaude}=await import('./claude.mjs');
  const fs=await import('node:fs');const crypto=await import('node:crypto');
  const claude=await scriptedClaude();t.after(()=>claude.close());
  claude.env.CLAUDE_CODE_OAUTH_TOKEN='fixture-injected-token';
  const own=claude.env.CLAUDE_CONFIG_DIR??=path.join(claude.env.HOME,'claude-config'),other=path.join(claude.home,'agents','claude','accounts','a1');
  write(path.join(claude.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'claude',id:'a1',label:'Work'}]));
  const signIn=(folder,id,token)=>{
    write(path.join(folder,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:id,organizationUuid:'fixture-org',organizationType:'claude_max',rateLimitTier:folder===own?'default_claude_max_20x':'default_claude_max_5x'}}));
    write(path.join(folder,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:token,expiresAt:Date.now()+3600000}}));
  };
  signIn(own,'fixture-default','fixture-token-default');signIn(other,'fixture-work','fixture-token-work');
  const reset=new Date(Date.now()+7200000).toISOString();
  const windows=(folder,plan,short,long,spend)=>write(path.join(folder,'claude-usage.json'),JSON.stringify({subscription_type:plan,rate_limits_available:true,rate_limits:{five_hour:{utilization:short,resets_at:reset},seven_day:{utilization:long,resets_at:reset},...(folder===own?{limits:[{kind:'weekly_scoped',scope:{model:{display_name:'Fable'}},percent:7,resets_at:Date.parse(reset)},{kind:'weekly_scoped',scope:{model:{display_name:'Opus'}},percent:11,resets_at:Date.parse(reset)/1000}]}:{}),extra_usage:{is_enabled:true,used_credits:spend,monthly_limit:5000}}}));
  windows(own,'max',42,17,1234);windows(other,'pro',71,29,500);
  let listener=await claude.start();const base='kuvo/agents/api/kuvo/limits';
  const reads=()=>claude.heard().filter(r=>r.request?.subtype==='get_usage');
  const get=async()=>{const r=await request(listener,'GET',base);assert.equal(r.status,200,r.text);return r.json.data;};
  const ask=async()=>{const r=await request(listener,'POST',base+'/refresh',{});assert.equal(r.status,200,r.text);return until(async()=>{const data=await get();return !data.refreshPending&&data;},'Claude refresh did not settle');};
  const idle=await get();assert.equal(idle.accounts.filter(a=>a.provider.startsWith('claude-code')).length,2);
  assert.ok(idle.accounts.filter(a=>a.provider.startsWith('claude-code')).every(a=>!a.windows.length));
  assert.equal(reads().length,0);
  const data=await ask();const byProvider=d=>Object.fromEntries(d.accounts.map(a=>[a.provider,a]));
  const accounts=byProvider(data);const identity=id=>crypto.createHash('sha256').update('kuvo-code plan limits account v1\nanthropic:'+id+'|fixture-org').digest('hex').slice(0,16);
  for(const [id,folder,plan,short,long,spend,who] of [['claude-code',own,'Ultra',.42,.17,12.34,'fixture-default'],['claude-code@a1',other,'Max',.71,.29,5,'fixture-work']]){
    const account=accounts[id];assert.ok(account,JSON.stringify(data));assert.equal(account.plan,plan);assert.equal(account.identity,identity(who));
    assert.equal(account.windows.find(w=>w.id==='five_hour').used,short);assert.equal(account.windows.find(w=>w.id==='seven_day').used,long);
    assert.deepEqual(account.extras.find(e=>e.id==='extra_usage'),{kind:'capped',id:'extra_usage',name:'Extra Usage',amount:spend,limit:50,unit:'usd'});
    const invocation=claude.heard().find(r=>r.argv&&r.env?.CLAUDE_CONFIG_DIR===folder&&reads().some(q=>q.pid===r.pid));assert.ok(invocation,JSON.stringify(claude.heard()));
    assert.equal(invocation.env.CLAUDE_CODE_OAUTH_TOKEN,undefined);assert.equal(invocation.env.ANTHROPIC_API_KEY,undefined);
  }
  assert.deepEqual(accounts['claude-code'].windows.map(w=>[w.id,w.used,w.minutes,w.resetsAt]),[['five_hour',.42,300,Date.parse(reset)],['seven_day',.17,10080,Date.parse(reset)],['seven_day_fable',.07,10080,Date.parse(reset)],['seven_day_opus',.11,10080,Date.parse(reset)]]);
  assert.equal(accounts['claude-code'].windows.at(-2).model,'Fable');
  if(process.platform==='darwin')for(const id of ['claude-code','claude-code@a1']){
    const why=accounts[id].extras.find(e=>e.id==='resets').message;assert.match(why,/Linux computer/);
    const row=data.rows.find(r=>r.provider===id);const refused=await request(listener,'POST',base+'/reset',{row:row.id});assert.equal(refused.status,409,refused.text);assert.equal(refused.json.message,why);
  }
  const workBefore=data.rows.find(r=>r.provider==='claude-code@a1');
  assert.equal(workBefore.rings.short.used,.71);assert.equal(workBefore.rings.long.used,.29);
  const shortLine=workBefore.card.lines.find(l=>l.window==='five_hour');assert.equal(shortLine.words[0].text,'29% left');assert.equal(shortLine.words.at(-1).at,Date.parse(reset));
  assert.ok(!JSON.stringify(shortLine.words).includes('lasts until reset'));
  assert.equal(reads().length,2);
  for(const secret of ['fixture-default','fixture-work','fixture-org','fixture-token-default','fixture-token-work','fixture-injected-token'])assert.ok(!JSON.stringify(data).includes(secret));
  // A malformed non-null meter is a failed snapshot, not evidence the
  // account no longer has a weekly allowance.
  write(path.join(other,'claude-usage.json'),JSON.stringify({subscription_type:'pro',rate_limits_available:true,rate_limits:{five_hour:{utilization:70,resets_at:reset},seven_day:{utilization:'malformed',resets_at:reset}}}));
  const firstFailure=await ask();
  const malformed=byProvider(firstFailure)['claude-code@a1'];
  assert.equal(malformed.problem?.kind,'failed');
  assert.deepEqual(malformed.windows,accounts['claude-code@a1'].windows);
  // One failed refresh leaves the last successful reading current, with its original deadline.
  const stillCurrent=firstFailure.rows.find(r=>r.provider==='claude-code@a1');
  assert.equal(stillCurrent.rings.short.state,'fresh');
  assert.ok(workBefore.card.lines.every(line=>line.freshUntil>line.age.at));
  assert.deepEqual(unsaid(stillCurrent.card.lines),unsaid(workBefore.card.lines));
  fs.unlinkSync(path.join(other,'claude-usage.json'));
  const failed=await ask();const kept=byProvider(failed)['claude-code@a1'];assert.equal(failed.refreshFailed,false,'The other account succeeded');assert.equal(kept.problem?.kind,'failed',JSON.stringify(kept));
  assert.deepEqual(kept.windows,accounts['claude-code@a1'].windows);assert.deepEqual(kept.extras,accounts['claude-code@a1'].extras);
  // After two failed reads the card keeps the numbers but no longer promises freshness.
  const workAfter=failed.rows.find(r=>r.provider==='claude-code@a1');
  assert.equal(workAfter.rings.short.used,.71);
  assert.equal(workAfter.rings.short.state,'stale');
  assert.equal(workAfter.rings.short.freshUntil,undefined);
  const staleLines=workBefore.card.lines.map(({freshUntil,...line})=>({...line,stale:true}));
  assert.deepEqual(unsaid(workAfter.card.lines),unsaid(staleLines));
  const readTimes=r=>r.usage.meters.map(m=>m.readAt);
  assert.deepEqual(readTimes(workAfter),readTimes(workBefore));
  assert.equal(workAfter.usage.meters.find(m=>m.title==='Extra Usage').freshForMs,0);
  const failedCount=reads().length;await claude.stop();listener=await claude.start();
  const afterRestart=(await get()).rows.find(r=>r.provider==='claude-code@a1');assert.deepEqual(readTimes(afterRestart),readTimes(workBefore));
  assert.equal(afterRestart.problem.kind,'failed');assert.equal(reads().length,failedCount);
  assert.equal(byProvider(failed)['claude-code'].problem,undefined);
  fs.unlinkSync(path.join(own,'claude-usage.json'));
  const offline=await ask();assert.equal(offline.refreshFailed,true);assert.deepEqual(offline.notices,failed.notices);
  const last=byProvider(offline);for(const id of ['claude-code','claude-code@a1'])assert.equal(last[id].problem.kind,'failed');
  assert.deepEqual(last['claude-code'].windows,byProvider(failed)['claude-code'].windows);assert.deepEqual(last['claude-code@a1'].windows,kept.windows);
  windows(own,'max',43,18,1234);
  fs.unlinkSync(path.join(other,'.credentials.json'));
  assert.ok(!byProvider(await get())['claude-code@a1']);
  signIn(other,'fixture-new','fixture-token-new');windows(other,'pro',3,7,25);
  const renewed=byProvider(await ask())['claude-code@a1'];assert.equal(renewed.identity,identity('fixture-new'));assert.equal(renewed.windows.find(w=>w.id==='five_hour').used,.03);assert.equal(renewed.problem,undefined);
  const count=reads().length;await claude.stop();listener=await claude.start();
  const restarted=byProvider(await get());assert.equal(restarted['claude-code@a1'].identity,renewed.identity);assert.deepEqual(restarted['claude-code@a1'].windows,renewed.windows);assert.equal(reads().length,count);
});

test('old Claude turn events keep only the named quota window and say the actual warning threshold',async t=>{
  const {scriptedClaude,result}=await import('./claude.mjs');
  const claude=await scriptedClaude({signedIn:true});t.after(()=>claude.close());
  claude.env.CLAUDE_CONFIG_DIR??=path.join(claude.env.HOME,'claude-config');
  write(path.join(claude.env.CLAUDE_CONFIG_DIR,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:'fixture-turn-account',organizationUuid:'fixture-org'}}));
  write(path.join(claude.env.CLAUDE_CONFIG_DIR,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-turn',expiresAt:Date.now()+3600000}}));
  const id='ses_old_claude_limits',base='kuvo/agents/api/kuvo/limits';
  claude.seed(id);const listener=await claude.start();
  const reset=Math.floor(Date.now()/1000)+7200;
  const event=(kind,used,threshold)=>({type:'rate_limit_event',rate_limit_info:{status:'allowed_warning',rateLimitType:kind,utilization:used,surpassedThreshold:threshold,resetsAt:reset}});
  claude.script('old window',[event('seven_day',.25,.25),event('seven_day',.25,.25),result(['$UUID'])]);
  await claude.prompt(id,'old window');let rows=await claude.idles(id);
  const get=async()=>{const r=await request(listener,'GET',base);assert.equal(r.status,200,r.text);return r.json.data.accounts.find(a=>a.provider==='claude-code');};
  // The turn's transcript supplies the event, not the resident's separate
  // native-usage feed. Its original unit case checks window parsing.
  const first=await until(async()=>{const account=await get();return account?.windows?.some(w=>w.used===.25)&&account;},'Claude old limit event did not reach the resident');
  assert.deepEqual(first.windows.map(w=>[w.id,w.used,w.minutes,w.resetsAt]),[['seven_day',.25,10080,reset*1000]]);
  assert.equal(JSON.stringify(rows).split("You've used 25% of your weekly Claude limit.").length-1,1);
  claude.script('near window',[event('seven_day_opus',.756,.75),event('five_hour',.9,.9),result(['$UUID'])]);
  await claude.prompt(id,'near window');rows=await claude.idles(id,2);
  assert.ok(JSON.stringify(rows).includes("You've used 76% of your weekly Opus limit."));
  assert.ok(JSON.stringify(rows).includes("You're close to your 5-hour Claude limit: 90% used."));
  const latest=await until(async()=>{const a=await get();return a?.windows.find(w=>w.id==='five_hour')?.used===.9&&a;},'Claude close limit was not accepted');
  assert.deepEqual(Object.fromEntries(latest.windows.map(w=>[w.id,w.used])),{seven_day:.25,seven_day_opus:.756,five_hour:.9});
});

test('a Claude turn that hears a newer quota while refresh waits keeps its newer window',async t=>{
  const {scriptedClaude,result}=await import('./claude.mjs');const fs=await import('node:fs');
  const claude=await scriptedClaude({signedIn:true});t.after(()=>claude.close());
  const own=claude.env.CLAUDE_CONFIG_DIR??=path.join(claude.env.HOME,'claude-config'),file=path.join(own,'claude-usage.json');
  write(path.join(own,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:'fixture-wait',organizationUuid:'fixture-org'}}));
  write(path.join(own,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-wait',expiresAt:Date.now()+3600000}}));
  const reset=Math.floor(Date.now()/1000)+7200,iso=new Date(reset*1000).toISOString();
  write(file,JSON.stringify({subscription_type:'max',rate_limits_available:true,rate_limits:{five_hour:{utilization:50,resets_at:iso},seven_day:{utilization:20,resets_at:iso}}}));
  write(file+'.hold','');
  const id='ses_claude_waiting_limit',base='kuvo/agents/api/kuvo/limits';claude.seed(id);
  const listener=await claude.start();
  const refresh=await request(listener,'POST',base+'/refresh',{});assert.equal(refresh.status,200,refresh.text);
  await until(()=>claude.heard().some(r=>r.request?.subtype==='get_usage'),'The maker did not start its read');
  const joined=await request(listener,'POST',base+'/refresh',{});assert.equal(joined.status,200,joined.text);
  const read=async()=>{const r=await request(listener,'GET',base);assert.equal(r.status,200,r.text);return r.json.data;};
  claude.script('newer turn',[{type:'rate_limit_event',rate_limit_info:{status:'allowed',rateLimitType:'five_hour',utilization:.51,resetsAt:reset}},{until:'newer-turn-ends'},result(['$UUID'])]);
  await claude.prompt(id,'newer turn');
  const account=d=>d.accounts.find(a=>a.provider==='claude-code');
  const before=await until(async()=>{const d=await read();return d.refreshPending&&account(d)?.windows?.some(w=>w.used===.51)&&account(d);},'The turn reading did not arrive during the held refresh');
  const {openLine}=await import('./adapter.mjs');const line=await openLine(listener,'',base+'/events',{},15000);t.after(()=>line.close());
  fs.unlinkSync(file+'.hold');
  let published=false;
  for await(const frame of line.frames()){
    if(frame.changed){const d=await read();if(!d.refreshPending&&account(d)?.windows.some(w=>w.id==='seven_day')){published=true;break;}}
  }
  line.close();assert.equal(published,true,'The completed Claude rings were not published');
  const settled=await until(async()=>{const d=await read();return !d.refreshPending&&account(d)?.windows?.some(w=>w.id==='seven_day')&&d;},'The held maker read did not finish');
  assert.equal(settled.refreshFailed,false);
  const windows=account(settled).windows;
  assert.deepEqual(windows.find(w=>w.id==='five_hour'),before.windows.find(w=>w.id==='five_hour'));
  assert.equal(windows.find(w=>w.id==='seven_day').used,.2);
  const row=settled.rows.find(r=>r.provider==='claude-code');assert.equal(row.rings.short.used,.51);assert.equal(row.rings.long.used,.2);
  assert.equal(claude.heard().filter(r=>r.request?.subtype==='get_usage').length,1,'An overlapping refresh must not launch another read');
  // The completed turn has its own fresh read now (325ec30242), unlike the
  // earlier in-flight request. It must be allowed to update the accepted window.
  write(file,JSON.stringify({subscription_type:'max',rate_limits_available:true,rate_limits:{five_hour:{utilization:52,resets_at:iso},seven_day:{utilization:20,resets_at:iso}}}));
  claude.go('newer-turn-ends');
  await claude.idles(id);
  const next=await until(async()=>{const d=await read();return !d.refreshPending&&account(d)?.windows.find(w=>w.id==='five_hour')?.used===.52&&d;},'The post-turn maker reading did not arrive');
  assert.equal(next.rows.find(r=>r.provider==='claude-code').rings.short.used,.52);
  assert.equal(claude.heard().filter(r=>r.request?.subtype==='get_usage').length,2);
});

test('Claude’s default account uses the Terminal sign-in when there is no config folder override',async t=>{
  const {scriptedClaude}=await import('./claude.mjs');const claude=await scriptedClaude();t.after(()=>claude.close());
  delete claude.env.CLAUDE_CONFIG_DIR;
  write(path.join(claude.env.HOME,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:'fixture-terminal',organizationUuid:'fixture-org'}}));
  write(path.join(claude.env.HOME,'.claude','.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-terminal',expiresAt:Date.now()+3600000}}));
  const reset=new Date(Date.now()+7200000).toISOString();
  write(path.join(claude.env.HOME,'claude-usage.json'),JSON.stringify({subscription_type:'pro',rate_limits_available:true,rate_limits:{five_hour:{utilization:1,resets_at:reset},seven_day:{utilization:2,resets_at:reset}}}));
  const listener=await claude.start(),base='kuvo/agents/api/kuvo/limits';
  const reply=await request(listener,'POST',base+'/refresh',{});assert.equal(reply.status,200,reply.text);
  const account=await until(async()=>{const r=await request(listener,'GET',base);return !r.json.data.refreshPending&&r.json.data.accounts.find(a=>a.provider==='claude-code'&&a.windows.length);},'The Terminal Claude account was not read');
  assert.deepEqual(account.windows.map(w=>w.used),[.01,.02]);
  const call=claude.heard().find(r=>r.request?.subtype==='get_usage');assert.ok(call);assert.equal(claude.heard().find(r=>r.argv&&r.pid===call.pid).env.CLAUDE_CONFIG_DIR,undefined);
});

test('Codex uses each account’s own folder and only ChatGPT sign-ins have plan windows',async t=>{
  const crypto=await import('node:crypto');const fs=await import('node:fs');const http=await import('node:http');const {DatabaseSync}=await import('node:sqlite');
  const codex=await scriptedCodex();t.after(()=>codex.close());
  const own=path.join(codex.root,'.codex'),work=path.join(codex.home,'agents','codex','accounts','a1'),key=path.join(codex.home,'agents','codex','accounts','a2');
  write(path.join(codex.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'codex',id:'a1',label:'Work'},{kind:'codex',id:'a2',label:'API'}]));
  const signIn=(folder,member)=>{const token=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:'fixture-workspace',chatgpt_user_id:member}})).toString('base64url'),'fixture'].join('.');write(path.join(folder,'auth.json'),JSON.stringify({auth_mode:'chatgpt',tokens:{access_token:token,account_id:'fixture-workspace'}}));return token;};
  const ownToken=signIn(own,'personal');signIn(work,'work');write(path.join(key,'auth.json'),JSON.stringify({auth_mode:'apikey',OPENAI_API_KEY:'fixture-key'}));
  const reset=Math.floor(Date.now()/1000)+7200;
  const maker=http.createServer((req,res)=>{
    assert.ok(['/chatgpt','/chatgpt/resets'].includes(req.url));assert.equal(req.headers.authorization,'Bearer '+ownToken);assert.equal(req.headers['chatgpt-account-id'],'fixture-workspace');
    if(req.url==='/chatgpt/resets'){res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify({available_count:1,credits:[{id:'credit',status:'available',expires_at:reset+7200}]}));return;}
    res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify({plan_type:'plus',rate_limit:{primary_window:{used_percent:42,limit_window_seconds:18000,reset_at:reset},secondary_window:{used_percent:17,limit_window_seconds:604800,reset_at:reset}},additional_rate_limits:[{limit_name:'GPT-5.3-Codex-Spark',limit_id:'gpt-5.3-codex-spark',rate_limit:{primary_window:{used_percent:12,limit_window_seconds:18000,reset_at:reset}}}],credits:{has_credits:true,balance:823},rate_limit_reset_credits:{available_count:1}}));
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  codex.env.KUVO_TEST_USAGE_BASE='http://127.0.0.1:'+maker.address().port+'/';
  const engineFolder=path.join(codex.home,'data','opencode');fs.mkdirSync(engineFolder,{recursive:true});
  const engine=new DatabaseSync(path.join(engineFolder,'opencode.db'));engine.exec('CREATE TABLE credential(id TEXT,integration_id TEXT,value TEXT,active INTEGER,time_updated INTEGER)');
  engine.prepare('INSERT INTO credential VALUES(?,?,?,?,?)').run('own','openai',JSON.stringify({type:'oauth',access:ownToken,expires:Date.now()+3600000,metadata:{accountID:'fixture-workspace'}}),1,Date.now());engine.close();
  const limits=(folder,short,long,credits,spark)=>write(path.join(folder,'codex-limits.json'),JSON.stringify({rateLimitsByLimitId:{codex:{planType:'plus',primary:{usedPercent:short,windowDurationMins:300,resetsAt:reset},secondary:{usedPercent:long,windowDurationMins:10080,resetsAt:reset},credits:{hasCredits:true,balance:String(credits)}},...(spark?{'gpt-5.3-codex-spark':{limitName:'GPT-5.3-Codex-Spark',primary:{usedPercent:spark,windowDurationMins:300,resetsAt:reset}}}:{})},rateLimitResetCredits:{availableCount:1,credits:[{id:'credit',status:'available',expiresAt:reset+7200}]}}));
  limits(own,42,17,823,12);limits(work,71,29,150,23);
  const listener=await codex.start(),base='kuvo/agents/api/kuvo/limits';
  const get=async()=>{const r=await request(listener,'GET',base);assert.equal(r.status,200,r.text);return r.json.data;};
  const read=async()=>{const r=await request(listener,'POST',base+'/refresh',{});assert.equal(r.status,200,r.text);return until(async()=>{const data=await get();return !data.refreshPending&&data;},'Codex account refresh did not settle');};
  const byProvider=d=>Object.fromEntries(d.accounts.map(a=>[a.provider,a]));
  const initial=byProvider(await get());assert.ok(!initial['codex-cli@a2']);assert.equal(codex.sent('account/rateLimits/read').length,0);
  const result=await read(),rows=byProvider(result);assert.ok(!rows['codex-cli@a2']);
  const identity=user=>crypto.createHash('sha256').update('kuvo-code plan limits account v1\nchatgpt:fixture-workspace/'+user).digest('hex').slice(0,16);
  for(const [id,folder,user,short,long,credits,spark] of [['codex-cli',own,'personal',.42,.17,823,.12],['codex-cli@a1',work,'work',.71,.29,150,.23]]){
    const account=rows[id];assert.ok(account,JSON.stringify(result));assert.equal(account.identity,identity(user));assert.equal(account.plan,'Plus');
    assert.deepEqual(Object.fromEntries(account.windows.map(w=>[w.id,w.used])),{primary:short,secondary:long,'gpt-5.3-codex-spark.primary':spark});
    assert.equal(account.windows.find(w=>w.id==='gpt-5.3-codex-spark.primary').model,'GPT-5.3-Codex-Spark');
    assert.deepEqual(account.extras.find(e=>e.id==='credits'),{kind:'left',id:'credits',name:'Extra Usage',amount:credits,unit:'credits'});
    assert.equal(account.extras.find(e=>e.id==='resets').count,1);
    const invocation=codex.heard().find(r=>r.env?.CODEX_HOME===folder&&codex.heard().some(q=>q.pid===r.pid&&q.message?.method==='account/rateLimits/read'));assert.ok(invocation,JSON.stringify(codex.heard()));
  }
  assert.equal(rows.openai.identity,rows['codex-cli'].identity);assert.equal(result.rows.filter(r=>r.identity===identity('personal')).length,1);
  assert.equal(codex.sent('account/rateLimits/read').length,2);assert.ok(!codex.heard().some(r=>r.env?.CODEX_HOME===key));
  assert.ok(!JSON.stringify(result).includes('fixture-workspace'));
  const unavailable=path.join(work,'codex-limits-refused');write(unavailable,'');
  const partial=await read(),held=byProvider(partial)['codex-cli@a1'];assert.equal(partial.refreshFailed,false);
  assert.equal(held.problem?.kind,'failed',JSON.stringify(held));assert.deepEqual(held.windows,rows['codex-cli@a1'].windows);assert.deepEqual(held.extras,rows['codex-cli@a1'].extras);
  assert.equal(byProvider(partial)['codex-cli'].problem,undefined);fs.unlinkSync(unavailable);
  // A demand refresh and the outside sign-in watcher both see this change.
  // Keep the new app-server's reading in flight until the watcher has spoken.
  const {feedOf}=await import('./agent-feed.mjs');
  const feed=await feedOf(listener,undefined);
  const previous=codex.heard().find(r=>r.env?.CODEX_HOME===work).pid;
  write(path.join(work,'codex-limits-held'),'');
  let switched;
  try {
    signIn(work,'new-member');limits(work,3,4,30,5);
    const reading=read();
    try {
      await until(()=>{
        const next=codex.heard().find(r=>r.env?.CODEX_HOME===work&&r.pid!==previous);
        return next&&codex.heard().some(r=>r.pid===next.pid&&r.message?.method==='account/rateLimits/read');
      },()=> 'The switched account did not start a new reader\n'+codex.log()+'\n'+JSON.stringify(codex.heard().slice(-12)));
      await feed.next(e=>e.type==='kuvo.agent.account.changed'&&e.data.integrationID==='codex-cli@a1','the outside sign-in change');
    } finally {
      write(path.join(work,'codex-limits-release'),'');
    }
    switched=byProvider(await reading)['codex-cli@a1'];
  } finally {
    feed.close();
  }
  assert.equal(switched.identity,identity('new-member'),JSON.stringify(switched)+'\n'+codex.log());assert.equal(switched.windows.find(w=>w.id==='primary')?.used,.03,JSON.stringify(switched)+'\n'+codex.log()+'\n'+JSON.stringify(codex.heard().slice(-12)));
  fs.unlinkSync(path.join(work,'auth.json'));assert.ok(!byProvider(await get())['codex-cli@a1']);
});

test('a Codex usage refresh follows a live sign-in switch without ending the old turn',async t=>{
  const {seedCodexAuth}=await import('./codex.mjs');
  const {createHash}=await import('node:crypto');
  const codex=await scriptedCodex({signedIn:false});t.after(()=>codex.close());
  const first='first@example.test',second='second@example.test';
  const identity=email=>createHash('sha256').update('kuvo-code plan limits account v1\nchatgpt:'+email).digest('hex').slice(0,16);
  const sign=email=>seedCodexAuth(path.join(codex.root,'.codex'),{type:'chatgpt',email,planType:'plus'});
  const reset=Math.floor(Date.now()/1000)+7200;
  const limits=used=>({rateLimits:{planType:'plus',primary:{usedPercent:used,windowDurationMins:300,resetsAt:reset}}});
  write(path.join(codex.root,'codex-limits-by-account.json'),JSON.stringify({[first]:limits(71),[second]:limits(3)}));
  sign(first);
  const id='ses_codex_switch',listener=await codex.start(),base='kuvo/agents/api/kuvo/limits';
  const read=async()=>{const r=await request(listener,'GET',base);assert.equal(r.status,200,r.text);return r.json.data;};
  const refresh=async()=>{
    assert.equal((await request(listener,'POST',base+'/refresh',{})).status,200);
    return until(async()=>{const data=await read();return !data.refreshPending&&data;},'The reading did not settle');
  };
  const rows=d=>d.rows.filter(r=>r.provider==='codex-cli');
  let result=rows(await refresh());assert.equal(result[0].identity,identity(first));assert.equal(result[0].rings.short.used,.71);
  codex.seed(id);
  codex.script('Keep working',[{until:'finish-old-turn'},['account/rateLimits/updated',{rateLimits:limits(99).rateLimits}],['item/completed',{item:{type:'agentMessage',id:'done',text:'Finished on the old server.'}}]]);
  await codex.prompt(id,'Keep working');
  const start=await until(()=>codex.heard().find(r=>r.message?.method==='turn/start'),'The old turn did not start');
  // The second press arrives during a read that started with A. It must
  // not be mistaken for a repeat press for the same sign-in.
  const own=path.join(codex.root,'.codex');
  write(path.join(own,'codex-limits-held'),'');
  const oldRead=request(listener,'POST',base+'/refresh',{});
  try {
    await until(()=>codex.sent('account/rateLimits/read').length===2,'The old account read did not start');
    sign(second);
    const reply=await request(listener,'POST',base+'/refresh',{});
    assert.equal(reply.status,200,reply.text);
    const waiting=await read();assert.equal(waiting.refreshPending,true);
    assert.ok(!rows(waiting).some(r=>r.identity===identity(second)&&r.rings.short?.used===.71),'A reading must never be attributed to B');
  } finally {write(path.join(own,'codex-limits-release'),'');}
  assert.equal((await oldRead).status,200);
  try {
    const settled=await until(async()=>{const d=await read();return !d.refreshPending&&d;},'The two refreshes did not settle');
    result=rows(settled);assert.equal(result.length,1);assert.equal(result[0].identity,identity(second));assert.equal(result[0].rings.short?.used,.03,JSON.stringify(result));
    assert.equal((await codex.rows(id)).filter(r=>r.type==='idle').length,0,'Refreshing usage interrupted the old turn');
    assert.ok(codex.heard().some(r=>r.pid!==start.pid&&r.message?.method==='account/rateLimits/read'));
  } finally {codex.go('finish-old-turn');}
  const transcript=await codex.idles(id);assert.ok(JSON.stringify(transcript).includes('Finished on the old server.'));
  result=rows(await read());assert.equal(result.length,1);assert.equal(result[0].identity,identity(second));assert.equal(result[0].rings.short.used,.03);
});

test('a Codex circle on another computer follows a sign-in switch even across a resident replacement',{timeout:120000},async t=>{
  const {standInCodex,seedCodexAuth}=await import('./codex.mjs');
  const {isolatedEnv}=await import('./adapter.mjs');
  const {createHash}=await import('node:crypto');
  const fs=await import('node:fs');
  const {computer,leases}=await bench(t,{agents:true});
  const a=await computer('Viewing',undefined,isolated);
  const b=await computer('RunningCodex',undefined,folder=>{
    const env=isolatedEnv(folder),bin=standInCodex(env.HOME,{signedIn:false});
    return {...isolated(folder),CODEX_HOME:path.join(env.HOME,'.codex'),KUVO_CODEX_ROOT:env.HOME,PATH:[bin,process.platform==='win32'?path.join(env.SystemRoot,'System32'):'/usr/bin:/bin'].join(path.delimiter)};
  });
  const sign=email=>seedCodexAuth(b.env.CODEX_HOME,{type:'chatgpt',email,planType:'plus'});
  const first='first@example.test',second='second@example.test';
  const identity=email=>createHash('sha256').update('kuvo-code plan limits account v1\nchatgpt:'+email).digest('hex').slice(0,16);
  const reset=Math.floor(Date.now()/1000)+7200;
  const limits=used=>({rateLimits:{planType:'plus',primary:{usedPercent:used,windowDurationMins:300,resetsAt:reset}}});
  write(path.join(b.env.HOME,'codex-limits-by-account.json'),JSON.stringify({[first]:limits(71),[second]:limits(3)}));
  sign(first);
  const main=a.connect(await a.start().ready()),base='kuvo/agents/api/kuvo/limits';
  const setup=await main('GET','kuvo/setup'),invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);await until(()=>leases.leaseFor(setup.json.setup),'Viewing computer lease missing');
  const joined=await b.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  let resident=b.start(),call=b.connect(await resident.ready());
  const read=async call=>{const r=await call('GET',base);assert.equal(r.status,200,r.text);return r.json.data;};
  const row=(data,email)=>data.rows.find(r=>r.identity===identity(email));
  const refresh=async call=>assert.equal((await call('POST',base+'/refresh',{})).status,200);
  await refresh(call);
  await until(async()=>row(await read(main),first)?.rings?.short?.used===.71,'First account did not reach viewing computer',30000,100);
  // A held app-server is deliberately still signed in as A after the resident goes.
  const heard=()=>fs.readFileSync(path.join(b.env.HOME,'codex-heard.jsonl'),'utf8').trim().split('\n').map(JSON.parse);
  const old=heard().find(r=>r.message?.method==='account/rateLimits/read').pid;
  resident.child.kill('SIGKILL');await resident.exited;
  assert.doesNotThrow(()=>process.kill(old,0),'The original app-server must still be held');
  sign(second);
  resident=b.start();call=b.connect(await resident.ready());
  await until(async()=>{const data=await read(main);return row(data,second)&&!row(data,first);},'New sign-in did not reach viewing computer',30000,100);
  await refresh(main);
  const next=await until(async()=>{const data=await read(main),shown=row(data,second);return shown?.rings?.short&&shown;},'New account did not get its next reading',30000,100);
  assert.equal(next.rings.short.used,.03,JSON.stringify(next));
  assert.ok(heard().some(r=>r.pid!==old&&r.message?.method==='account/rateLimits/read'),'The new sign-in needs its own reader');
  assert.ok(!row(await read(main),first));
});

test('a reset is refused when Codex itself reports another account, and zero inventory cannot be offered',async t=>{
  const codex=await scriptedCodex();t.after(()=>codex.close());
  const token=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:'fixture-reset-account',chatgpt_user_id:'fixture-member'}})).toString('base64url'),'fixture'].join('.');
  write(path.join(codex.root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:token,account_id:'fixture-reset-account'}}));
  const reset=Math.floor(Date.now()/1000)+7200,file=path.join(codex.root,'codex-limits.json');
  const maker=(accountId,count)=>write(file,JSON.stringify({accountId,rateLimits:{planType:'plus',primary:{usedPercent:100,windowDurationMins:300,resetsAt:reset}},rateLimitResetCredits:{availableCount:count,credits:count?[{id:'fixture-credit',status:'available',expiresAt:reset+3600}]:[]}}));
  maker('fixture-reset-account',1);
  const listener=await codex.start(),base='kuvo/agents/api/kuvo/limits';
  const refresh=async()=>{const r=await request(listener,'POST',base+'/refresh',{});assert.equal(r.status,200,r.text);return until(async()=>{const data=(await request(listener,'GET',base)).json.data;return !data.refreshPending&&data.rows.find(r=>r.provider==='codex-cli');},'Codex reset inventory did not arrive');};
  const first=await refresh(),row=first.id;
  const post=body=>request(listener,'POST',base+'/reset',body);
  const offered=await post({row});assert.equal(offered.status,200,offered.text);
  maker('fixture-other-account',1);
  const refused=await post({row,confirm:offered.json.data.confirm});assert.notEqual(refused.json?.data?.outcome,'reset');assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,0);
  maker('fixture-reset-account',1);
  const again=await post({row});assert.equal(again.status,200,again.text);
  const used=await post({row,confirm:again.json.data.confirm});assert.equal(used.json.data.outcome,'reset');assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,1);
  maker('fixture-reset-account',0);
  const zero=await refresh();assert.equal(zero.extras.find(e=>e.kind==='resets').count,0);assert.ok(!zero.card.resets?.action);
  const noOffer=await post({row});assert.equal(noOffer.status,409,noOffer.text);assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,1);
});

test('a second manual refresh joins a short running native read instead of starting the round again',async t=>{
  const {scriptedClaude}=await import('./claude.mjs');const fs=await import('node:fs');
  const claude=await scriptedClaude();t.after(()=>claude.close());
  const own=claude.env.CLAUDE_CONFIG_DIR??=path.join(claude.env.HOME,'claude-config'),file=path.join(own,'claude-usage.json');
  write(path.join(own,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:'fixture-coalesced',organizationUuid:'fixture-org'}}));
  write(path.join(own,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-coalesced',expiresAt:Date.now()+3600000}}));
  const reset=new Date(Date.now()+7200000).toISOString();write(file,JSON.stringify({subscription_type:'pro',rate_limits_available:true,rate_limits:{five_hour:{utilization:25,resets_at:reset}}}));write(file+'.hold','');
  const listener=await claude.start(),base='kuvo/agents/api/kuvo/limits';
  const asks=()=>claude.heard().filter(r=>r.request?.subtype==='get_usage');
  const first=request(listener,'POST',base+'/refresh',{});
  await until(()=>asks().length===1,'The first refresh did not reach Claude');
  const second=request(listener,'POST',base+'/refresh',{});
  // Allow the second HTTP request to reach the resident while the stand-in
  // remains held, then release well inside its two-second reply wait.
  await new Promise(resolve=>setTimeout(resolve,200));fs.unlinkSync(file+'.hold');
  for(const reply of await Promise.all([first,second]))assert.equal(reply.status,200,reply.text);
  await until(async()=>{const r=await request(listener,'GET',base);return !r.json.data.refreshPending&&r.json.data.accounts.some(a=>a.provider==='claude-code'&&a.windows[0]?.used===.25);},'Shared refresh did not complete');
  assert.equal(asks().length,1,JSON.stringify(claude.heard()));
});

test('an accepted quota expires on the open limits feed without starting another native reader', {timeout:25000},async t=>{
  const {scriptedClaude}=await import('./claude.mjs');const {openLine}=await import('./adapter.mjs');
  const claude=await scriptedClaude();t.after(()=>claude.close());
  const own=claude.env.CLAUDE_CONFIG_DIR??=path.join(claude.env.HOME,'claude-config');
  write(path.join(own,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:'fixture-expiry',organizationUuid:'fixture-org'}}));
  write(path.join(own,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-expiry',expiresAt:Date.now()+3600000}}));
  const id='ses_claude_quota_expiry';claude.seed(id);
  const listener=await claude.start(),base='kuvo/agents/api/kuvo/limits';
  const reset=Date.now()+5500,long=reset+7200000;
  write(path.join(own,'claude-usage.json'),JSON.stringify({subscription_type:'pro',rate_limits_available:true,rate_limits:{five_hour:{utilization:95,resets_at:new Date(reset).toISOString()},seven_day:{utilization:75,resets_at:new Date(long).toISOString()}}}));
  const reply=await request(listener,'POST',base+'/refresh',{});assert.equal(reply.status,200,reply.text);
  const get=async()=>{const r=await request(listener,'GET',base);assert.equal(r.status,200,r.text);return r.json.data.rows.find(r=>r.provider==='claude-code');};
  const before=await until(async()=>{const r=await get();return r?.rings?.short?.used===.95&&r;},'The first short window did not arrive');
  assert.equal(before.bar,'short');assert.equal(before.shortName,before.plan);
  assert.notEqual(before.extras,null,'An absent extra must not turn into a null array');
  const known=await request(listener,'POST','kuvo/agent-tools',{name:'plan_limits',arguments:{},session:id});assert.equal(known.status,200,known.text);assert.match(known.json.text,/5-hour window: 95% used/);
  const line=await openLine(listener,'',base+'/events',{},12000);t.after(()=>line.close());
  let after;
  try {
    for await(const frame of line.frames()){
      if(frame.changed){const r=await get();if(!r?.rings.short&&r?.windows.some(w=>w.id==='five_hour'&&w.expired===true)){after=r;break;}}
    }
  } catch(error) {if(!after)throw new Error('The feed never published the expiry', {cause:error});}
  finally {line.close();}
  assert.ok(after);assert.equal(after.rings.short,undefined);assert.equal(after.bar,'long');assert.equal(after.rings.long.used,.75);
  const expired=after.windows.find(w=>w.id==='five_hour');assert.equal(expired.expired,true);assert.equal(expired.resetsAt,undefined);assert.equal(expired.amount,undefined);
  const resetMeter=after.usage.meters.find(m=>m.title==='5-hour');assert.equal(resetMeter.value,'0%');assert.equal(resetMeter.share,0);assert.equal(resetMeter.resetsAt,undefined);assert.equal(resetMeter.freshForMs,0);assert.equal(resetMeter.resetLabels[0].words,'Reset · waiting for a reading');
  const tool=await request(listener,'POST','kuvo/agent-tools',{name:'plan_limits',arguments:{},session:id});assert.equal(tool.status,200,tool.text);assert.match(tool.json.text,/started over, not read since/);
  assert.equal(claude.heard().filter(r=>r.request?.subtype==='get_usage').length,1,'Expiry itself does not launch another native CLI');
});

test('three account holders borrow one reading, a remote-only refresh chooses one holder, and a returning link catches up',{timeout:120000},async t=>{
  const http=await import('node:http');const fs=await import('node:fs');const {openLine,relayAddress}=await import('./adapter.mjs');
  const now=Date.now(),reset=Math.floor(now/1000)+7200,asked=[];let common=23;
  const maker=http.createServer((req,res)=>{
    const token=req.headers.authorization;asked.push(token);
    res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify({plan_type:'plus',rate_limit:{primary_window:{used_percent:token==='Bearer fixture-lab-other'?61:common,limit_window_seconds:18000,reset_at:reset}}}));
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer,leases,relay}=await bench(t);const env=folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'});
  const studio=await computer('ThreeStudio',undefined,env),lab=await computer('ThreeLab',undefined,env),third=await computer('ThreeThird',undefined,env);
  const sign=(token,id='fixture-common-account')=>[{integrationID:'openai',active:true,value:{type:'oauth',access:token,expires:now+3600000,metadata:{accountID:id}}}];
  setEngineCredentials(studio,sign('fixture-studio'));
  const base='kuvo/agents/api/kuvo/limits';const studioResident=studio.start(),studioCall=studio.connect(await studioResident.ready());
  const read=async call=>{const r=await call('GET',base);assert.equal(r.status,200,r.text);return r.json.data;};
  const refresh=async call=>{const r=await call('POST',base+'/refresh',{});assert.equal(r.status,200,r.text);return until(async()=>{const d=await read(call);return !d.refreshPending&&d;},'The local refresh did not finish');};
  const first=(await refresh(studioCall)).rows.find(r=>r.provider==='openai');assert.equal(first.rings.short.used,.23);assert.deepEqual(asked,['Bearer fixture-studio']);
  const setup=await studioCall('GET','kuvo/setup');
  const calls=[studioCall],residents=[studioResident];
  for(const computer of [lab,third]){
    const invite=await studioCall('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});assert.equal(invite.status,201,invite.text);
    await until(()=>leases.leaseFor(setup.json.setup),'The studio did not obtain its lease');
    const joined=await computer.join(invite.json.code);assert.equal(joined.code,0,joined.log);
    setEngineCredentials(computer,sign(computer===lab?'fixture-lab':'fixture-third'));
    const resident=computer.start(),listener=await resident.ready(),call=computer.connect(listener);residents.push(resident);calls.push(call);
    // (Until it has, the joining computer may show the account waiting for its first reading, with no ring.)
    await until(async()=>{const d=await read(call);return d.rows.find(r=>r.id===first.id)?.rings?.short?.used===.23;},'Joining computer did not learn the reading',30000,100);
    await queueReady((method,route)=>request(listener,method,route),'kuvo/box/at-work');
    const line=await openLine(listener,'','kuvo/box/at-work/events',{},30000);t.after(()=>line.close());
    try{await until(async()=>{const d=await read(call);return d.accounts.find(a=>a.provider==='openai')?.windows[0]?.used===.23&&d.accounts.find(a=>a.provider==='openai')?.checked===undefined;},'Joining computer did not borrow the peer’s fresh reading',20000,100);}finally{line.close();}
  }
  await until(async()=>{const views=await Promise.all(calls.map(read));return views.every(d=>d.rows.filter(r=>r.id===first.id).length===1&&d.rows.find(r=>r.id===first.id).boxes.length===3);},'Three holders did not converge',30000,100);
  assert.deepEqual(asked,['Bearer fixture-studio']);
  // The Lab now uses its own separate account, so refreshing there asks one
  // holder of the other account, not both. All three names stay distinct.
  setEngineCredentials(lab,sign('fixture-lab-other','fixture-other-account'));const before=asked.length;
  const changed=await refresh(calls[1]);const other=changed.rows.find(r=>r.rings.short?.used===.61);assert.ok(other&&other.id!==first.id);
  await until(()=>asked.length>=before+2,'Refresh did not reach a remote-only account',30000,100);
  assert.equal(asked.slice(before).filter(a=>a==='Bearer fixture-lab-other').length,1);
  assert.equal(asked.slice(before).filter(a=>a!=='Bearer fixture-lab-other').length,1);
  await until(async()=>{const views=await Promise.all(calls.map(read));return views.every(d=>d.rows.some(r=>r.id===first.id)&&d.rows.some(r=>r.id===other.id)&&new Set(d.rows.filter(r=>[first.id,other.id].includes(r.id)).map(r=>r.title)).size===2);},'The distinct account names did not reach all computers',30000,100);
  const local=JSON.parse(fs.readFileSync(path.join(studio.home,'run','link.json'),'utf8'));
  const address=relayAddress(Buffer.from(local.secret,'base64url'));const reconnect=relay.disconnect(address);t.after(reconnect);
  await until(()=>!relay.has(address),'The test relay did not disconnect the studio');
  common=37;await refresh(calls[2]);
  await until(async()=>{const d=await read(calls[1]);return d.rows.find(r=>r.id===first.id)?.rings?.short?.used===.37;},'The connected peer did not get the new reading',30000,100);
  reconnect();
  await until(async()=>{const d=await read(studioCall);return d.rows.find(r=>r.id===first.id)?.rings?.short?.used===.37;},'The returning computer did not catch up on the missed reading',30000,100);
  for(const view of await Promise.all(calls.map(read)))for(const secret of ['fixture-studio','fixture-lab','fixture-third','fixture-common-account','fixture-other-account'])assert.ok(!JSON.stringify(view).includes(secret));
});

test('two local warning decisions for one account converge on the smaller pin and retain it through restart',{timeout:120000},async t=>{
  const http=await import('node:http');const fs=await import('node:fs');const now=Date.now(),reset=Math.floor(now/1000)+7200;let used=89;
  const maker=http.createServer((req,res)=>{res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify({plan_type:'plus',rate_limit:{primary_window:{used_percent:used,limit_window_seconds:18000,reset_at:reset}}}));});
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer,leases}=await bench(t);const env=folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'});
  const a=await computer('PinA',undefined,env),b=await computer('PinB',undefined,env);
  const sign=token=>[{integrationID:'openai',active:true,value:{type:'oauth',access:token,expires:now+3600000,metadata:{accountID:'fixture-pinned-account'}}}];setEngineCredentials(a,sign('fixture-a'));
  const base='kuvo/agents/api/kuvo/limits';let ar=a.start(),ac=a.connect(await ar.ready());
  const reading=async call=>{const result=await call('GET',base);assert.equal(result.status,200,result.text);return result.json.data;};
  const refresh=async call=>{assert.equal((await call('POST',base+'/refresh',{})).status,200);return until(async()=>{const d=await reading(call);return !d.refreshPending&&d.rows.find(r=>r.provider==='openai')?.rings?.short?.used===used/100&&d;},'The maker reading did not settle');};
  assert.equal((await ac('PUT',route,{notifications:{underTenPercent:true,healthyToClose:false,closeToRunningOut:false}})).status,200);
  await refresh(ac);const setup=await ac('GET','kuvo/setup');const invite=await ac('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});assert.equal(invite.status,201,invite.text);await until(()=>leases.leaseFor(setup.json.setup),'PinA lease unavailable');
  const joined=await b.join(invite.json.code);assert.equal(joined.code,0,joined.log);setEngineCredentials(b,sign('fixture-b'));let br=b.start(),bc=b.connect(await br.ready());await refresh(bc);
  const row=(await reading(ac)).rows.find(r=>r.provider==='openai');await until(async()=>{const views=await Promise.all([reading(ac),reading(bc)]);return views.every(d=>d.rows.find(r=>r.id===row.id)?.boxes.length===2);},'Both account holders not known',30000,100);
  // Either may be the one that warns: it does once it has the setup's settings.
  await until(async()=>(await bc('GET',route)).json.data.settings.notifications?.underTenPercent===true,'PinB did not learn the notification settings',30000,100);
  const keys=(await Promise.all([reading(ac),reading(bc)])).map(d=>d.rows.find(r=>r.id===row.id).boxes.find(m=>m.here).key);const pin=[...keys].sort()[0];
  const forward=keys[0]===pin?ac:bc,source=keys[0]===pin?bc:ac;
  used=92;const crossed=await refresh(source);const fact=crossed.notices.find(n=>n.milestone==='underTenPercent');assert.ok(fact);assert.equal(fact.forwarder,pin);
  await until(async()=>{const d=await reading(forward);return d.notices.some(n=>n.id===fact.id);},'The peer warning did not arrive',30000,100);
  await until(async()=>{const response=await forward('GET','kuvo/notices');return response.json.notices.filter(n=>n.notice.data?.notice===fact.id).length===1;},'The pinned holder did not forward its peer’s decision',30000,100);
  assert.ok(!(await source('GET','kuvo/notices')).json.notices.some(n=>n.notice.data?.notice===fact.id));
  await refresh(forward);
  await Promise.all([ar.stop(),br.stop()]);
  const files=[a,b].map(box=>path.join(box.home,'agents','usage','accepted-limits.json'));
  // Both readers can have decided the same occurrence before either saw the
  // other's answer. These are valid kept facts, each with its own earlier pin.
  for(let i=0;i<files.length;i++){
    const saved=JSON.parse(fs.readFileSync(files[i],'utf8'));const entry=saved.entries.openai;assert.ok(entry);entry.notices=[{...fact,forwarder:keys[i]}];write(files[i],JSON.stringify(saved));
  }
  ar=a.start();br=b.start();ac=a.connect(await ar.ready());bc=b.connect(await br.ready());
  await until(async()=>{const views=await Promise.all([reading(ac),reading(bc)]);return views.every(d=>d.notices.find(n=>n.id===fact.id)?.forwarder===pin);},'Conflicting notice pins did not converge',30000,100);
  for(const file of files){const saved=JSON.parse(fs.readFileSync(file,'utf8'));assert.equal(saved.entries.openai.notices.find(n=>n.id===fact.id).forwarder,pin);}
  const larger=keys[0]===pin?1:0;await (larger?ar:br).stop();await (larger?br:ar).stop();
  const resident=(larger?b:a).start(),call=(larger?b:a).connect(await resident.ready());
  const retained=await until(async()=>{const d=await reading(call);return d.notices.find(n=>n.id===fact.id);},'The kept warning did not appear after restart');assert.equal(retained.forwarder,pin);
});

test('one computer’s refused sign-in cannot stand in for another computer’s successful reading',{timeout:90000},async t=>{
  const http=await import('node:http');const {openLine}=await import('./adapter.mjs');const now=Date.now(),reset=Math.floor(now/1000)+7200,asked=[];
  const maker=http.createServer((req,res)=>{const token=req.headers.authorization;asked.push(token);const ok=token==='Bearer fixture-good';res.writeHead(ok?200:401,{'Content-Type':'application/json'});res.end(JSON.stringify(ok?{plan_type:'plus',rate_limit:{primary_window:{used_percent:23,limit_window_seconds:18000,reset_at:reset}}}:{}));});
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer,leases}=await bench(t);const env=folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'});
  const first=await computer('RefusedHolder',undefined,env),second=await computer('GoodHolder',undefined,env);
  const sign=token=>[{integrationID:'openai',active:true,value:{type:'oauth',access:token,expires:now+3600000,metadata:{accountID:'fixture-common'}}}];setEngineCredentials(first,sign('fixture-refused'));
  const main=first.connect(await first.start().ready()),base='kuvo/agents/api/kuvo/limits';
  assert.equal((await main('POST',base+'/refresh',{})).status,200);
  const refused=await until(async()=>{const d=(await main('GET',base)).json.data;return !d.refreshPending&&d.rows.find(r=>r.provider==='openai'&&r.problem?.kind==='expired');},'The first holder was not refused');
  const setup=await main('GET','kuvo/setup'),invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});assert.equal(invite.status,201,invite.text);await until(()=>leases.leaseFor(setup.json.setup),'First holder lease unavailable');
  const joined=await second.join(invite.json.code);assert.equal(joined.code,0,joined.log);setEngineCredentials(second,sign('fixture-good'));const listener=await second.start().ready(),call=second.connect(listener);
  await until(async()=>{const d=(await call('GET',base)).json.data;return d.rows.some(r=>r.id===refused.id&&r.problem?.kind==='expired');},'The second computer never heard the refusal',30000,100);
  await queueReady((method,route)=>request(listener,method,route),'kuvo/box/at-work');
  const line=await openLine(listener,'','kuvo/box/at-work/events',{},30000);t.after(()=>line.close());
  try{await until(async()=>{const d=(await call('GET',base)).json.data;return !d.refreshPending&&d.rows.find(r=>r.id===refused.id)?.rings?.short?.used===.23;},'A failed peer reading prevented the healthy holder from reading',20000,100);}finally{line.close();}
  await until(async()=>{const d=(await main('GET',base)).json.data;return d.rows.find(r=>r.id===refused.id)?.rings?.short?.used===.23;},'The first computer did not receive the healthy reading',30000,100);
  assert.deepEqual(asked,['Bearer fixture-refused','Bearer fixture-good']);
});

test('a switched Copilot sign-in with unknown login reads its own plan rather than borrowing its old peer identity',{timeout:90000},async t=>{
  const http=await import('node:http');const {openLine}=await import('./adapter.mjs');const now=Date.now(),asked=[];
  const maker=http.createServer((req,res)=>{const token=req.headers.authorization;asked.push(token);const different=token==='token fixture-new';res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify({login:different?'NewLogin':'SharedLogin',copilot_plan:'individual_pro',quota_reset_date:new Date(now+86400000).toISOString(),quota_snapshots:{premium_interactions:{entitlement:100,remaining:different?30:60,percent_remaining:different?30:60}}}));});
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer,leases}=await bench(t);const env=folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'});
  const studio=await computer('CopilotStudio',undefined,env),lab=await computer('CopilotLab',undefined,env);
  const sign=token=>[{integrationID:'github-copilot',active:true,value:{type:'oauth',refresh:token,access:'fixture-short',expires:now-1}}];setEngineCredentials(studio,sign('fixture-studio'));
  const base='kuvo/agents/api/kuvo/limits',main=studio.connect(await studio.start().ready());
  const refresh=async call=>{assert.equal((await call('POST',base+'/refresh',{})).status,200);return until(async()=>{const d=(await call('GET',base)).json.data;return !d.refreshPending&&d.accounts.find(a=>a.provider==='github-copilot'&&a.windows.length);},'Copilot maker reading did not arrive');};
  const first=await refresh(main);assert.ok(first.identity);
  const setup=await main('GET','kuvo/setup'),invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});assert.equal(invite.status,201,invite.text);await until(()=>leases.leaseFor(setup.json.setup),'Studio lease unavailable');
  const joined=await lab.join(invite.json.code);assert.equal(joined.code,0,joined.log);setEngineCredentials(lab,sign('fixture-lab'));let resident=lab.start(),call=lab.connect(await resident.ready());assert.equal((await refresh(call)).identity,first.identity);
  await resident.stop();setEngineCredentials(lab,sign('fixture-new'));resident=lab.start();const listener=await resident.ready();call=lab.connect(listener);
  await queueReady((method,route)=>request(listener,method,route),'kuvo/box/at-work');
  const line=await openLine(listener,'','kuvo/box/at-work/events',{},30000);t.after(()=>line.close());
  try{
    const switched=await until(async()=>{const result=(await call('GET',base)).json.data;const own=result.accounts.find(a=>a.provider==='github-copilot');return !result.refreshPending&&own?.windows.some(w=>w.used===.7)&&own;},'The switched Copilot credential did not get its own reading',20000,100);
    assert.notEqual(switched.identity,first.identity);assert.ok(switched.checked);
  }finally{line.close();}
  assert.deepEqual(asked,['token fixture-studio','token fixture-lab','token fixture-new']);
});

test('a secondary Claude account uses its own configured card, not the family card, for warning visibility',async t=>{
  const {scriptedClaude,result}=await import('./claude.mjs');const crypto=await import('node:crypto');
  const card='claude@'+crypto.createHash('sha256').update('user-secondary|organization').digest('hex').slice(0,8);
  const layout=placed=>({placed,providerOrder:[],metricOrder:{},pinned:[],expanded:[],expandOnEnable:[],seeded:[]});
  for(const visible of [false,true]){
    const claude=await scriptedClaude({signedIn:true});t.after(()=>claude.close());
    const home=path.join(claude.home,'agents','claude','accounts','secondary');
    write(path.join(claude.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'claude',id:'secondary',label:'Work'}]));
    write(path.join(home,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:'user-secondary',organizationUuid:'organization'}}));
    write(path.join(home,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-secondary',expiresAt:Date.now()+3600000}}));
    const id='ses_secondary_card_'+String(visible);claude.seed(id);const session=claude.saved(id);session.model.providerID='claude-code@secondary';write(path.join(claude.home,'agents','sessions',id,'session.json'),JSON.stringify(session));const listener=await claude.start();
    const setting=await request(listener,'PUT',route,{notifications:{underTenPercent:true,healthyToClose:false,closeToRunningOut:false},providers:{known:['claude',card],enabled:visible?[card]:['claude',card]},layout:layout(visible?[card+'.weekly']:['claude.weekly'])});assert.equal(setting.status,200,setting.text);
    const reset=Math.floor(Date.now()/1000)+7200,base='kuvo/agents/api/kuvo/limits';let turns=0;
    const sample=async used=>{const text='secondary '+ ++turns;claude.script(text,[{type:'rate_limit_event',rate_limit_info:{status:'allowed',rateLimitType:'seven_day',utilization:used,resetsAt:reset}},result(['$UUID'])]);await claude.prompt(id,text);await claude.idles(id,turns);return until(async()=>{const r=await request(listener,'GET',base);return r.json.data.rows.find(r=>r.provider==='claude-code@secondary')?.rings.long?.used===used&&r.json.data;},'The secondary Claude reading did not reach the limits route');};
    await sample(.5);const data=await sample(.95);const facts=data.notices.filter(n=>n.window==='seven_day');
    assert.equal(facts.length,visible?1:0,JSON.stringify(facts));
    if(visible)assert.equal(facts[0].accountName,'Claude Code · Plan not checked · Work');
    await claude.stop();
  }
});

test('before any card layout is configured, only Claude’s default meters decide notices',async t=>{
  const {scriptedClaude,result}=await import('./claude.mjs');const claude=await scriptedClaude({signedIn:true});t.after(()=>claude.close());
  claude.env.CLAUDE_CONFIG_DIR??=path.join(claude.env.HOME,'claude-config');
  write(path.join(claude.env.CLAUDE_CONFIG_DIR,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:'fixture-default-meters',organizationUuid:'fixture-org'}}));
  write(path.join(claude.env.CLAUDE_CONFIG_DIR,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-default-meters',expiresAt:Date.now()+3600000}}));
  const id='ses_default_meters';claude.seed(id);const listener=await claude.start();
  assert.equal((await request(listener,'PUT',route,{notifications:{underTenPercent:true,healthyToClose:false,closeToRunningOut:false}})).status,200);
  const reset=Math.floor(Date.now()/1000)+7200;let turns=0;
  const sample=async(kind,used)=>{const text='meter '+ ++turns;claude.script(text,[{type:'rate_limit_event',rate_limit_info:{status:'allowed',rateLimitType:kind,utilization:used,resetsAt:reset}},result(['$UUID'])]);await claude.prompt(id,text);await claude.idles(id,turns);return until(async()=>{const r=await request(listener,'GET','kuvo/agents/api/kuvo/limits');return r.json.data.rows.find(r=>r.provider==='claude-code')?.windows.find(w=>w.id===kind)?.used===used&&r.json.data;},'The default meter reading did not arrive');};
  await sample('seven_day_sonnet',.5);assert.deepEqual((await sample('seven_day_sonnet',.95)).notices,[]);
  await sample('seven_day',.5);const visible=await sample('seven_day',.95);assert.deepEqual(visible.notices.map(n=>n.window),['seven_day']);
});

test('a Claude account heard only through turns inherits the peer’s earlier warning decision',{timeout:120000},async t=>{
  const {claudeEnvironment,seedSession,result,stopFixtureHolders}=await import('./claude.mjs');
  const {isolatedEnv}=await import('./adapter.mjs');
  const {computer,leases}=await bench(t);
  const env=folder=>claudeEnvironment(boxBinary(),path.join(folder,'box'),{...isolatedEnv(folder),...isolated(folder)},{signedIn:true,turns:true});
  const a=await computer('TurnStudio',undefined,env),b=await computer('TurnLab',undefined,env);
  for(const box of [a,b]){
    write(path.join(box.env.CLAUDE_CONFIG_DIR,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:'fixture-shared-turn',organizationUuid:'fixture-org'}}));
    write(path.join(box.env.CLAUDE_CONFIG_DIR,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-turn',expiresAt:Date.now()+3600000}}));
    if(box===a)seedSession(box.home,'ses_claude_peer_turn_studio');
  }
  const reset=Math.floor(Date.now()/1000)+7200,base='kuvo/agents/api/kuvo/limits';
  const ar=a.start(),ac=a.connect(await ar.ready());
  assert.equal((await ac('PUT',route,{notifications:{underTenPercent:true,healthyToClose:false,closeToRunningOut:false}})).status,200);
  const read=async call=>(await call('GET',base)).json.data;
  const sample=async(box,call,used)=>{
    const text='turn '+used;
    write(path.join(box.env.HOME,'claude-script.json'),JSON.stringify({[text]:[{type:'rate_limit_event',rate_limit_info:{status:'allowed',rateLimitType:'five_hour',utilization:used,resetsAt:reset}},result(['$UUID'])]}));
    const session='kuvo/agents/api/session/'+(box===a?'ses_claude_peer_turn_studio':'ses_claude_peer_turn_lab');
    const r=await call('POST',session+'/prompt',{id:'msg_peer_'+Math.round(used*100),text},{'x-kuvo-from':'app'});assert.equal(r.status,200,r.text);
    const data=await until(async()=>{const d=await read(call);return d.accounts.find(a=>a.provider==='claude-code')?.windows.some(w=>w.used===used)&&d;},'The local turn was not accepted',20000,100);
    return data;
  };
  await sample(a,ac,.89);const crossed=await sample(a,ac,.91);assert.equal(crossed.notices.length,1);const fact=crossed.notices[0];
  const setup=await ac('GET','kuvo/setup'),invite=await ac('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});assert.equal(invite.status,201,invite.text);await until(()=>leases.leaseFor(setup.json.setup),'Studio lease unavailable');
  const joined=await b.join(invite.json.code);assert.equal(joined.code,0,joined.log);seedSession(b.home,'ses_claude_peer_turn_lab');const br=b.start(),bc=b.connect(await br.ready());
  await until(async()=>{const d=await read(bc);return d.notices.some(n=>n.id===fact.id)&&d.rows.find(r=>r.id===fact.row)?.rings?.short?.used===.91;},'Lab did not learn the turn warning',30000,100);
  await until(async()=>{const r=await bc('GET',route);return r.json.data.settings.notifications?.underTenPercent===true;},'Lab did not learn the notification settings');
  const repeated=await sample(b,bc,.92);assert.deepEqual(repeated.notices.map(n=>n.id),[fact.id]);
  // The read after each turn gets no answer from this maker: what's known stays what the turns said.
  const mine=d=>d.accounts.find(a=>a.provider==='claude-code');
  const after=await until(async()=>{const d=await read(bc);return !d.refreshPending&&mine(d).checked&&d;},'The read after the turn did not end',20000,100);
  assert.ok(mine(after).problem,JSON.stringify(mine(after)));assert.deepEqual(mine(after).windows.map(w=>w.used),[.92]);
  assert.deepEqual(after.notices.map(n=>n.id),[fact.id]);
  await Promise.all([ar.stop(),br.stop()]);
  await Promise.all([stopFixtureHolders(a.home),stopFixtureHolders(b.home)]);
});

// Hold the maker's account confirmation, not its spend, so the resident can
// be stopped at the real durable-before-send boundary.
test('a stopped reset between its saved sending journal and the maker request resumes once',{timeout:90000},async t=>{
  const fs=await import('node:fs');const codex=await scriptedCodex();t.after(()=>codex.close());
  const token=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:'fixture-send',chatgpt_user_id:'fixture-member'}})).toString('base64url'),'fixture'].join('.');
  write(path.join(codex.root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:token,account_id:'fixture-send'}}));
  const reset=Math.floor(Date.now()/1000)+7200;write(path.join(codex.root,'codex-limits.json'),JSON.stringify({accountId:'fixture-send',rateLimits:{planType:'plus',primary:{usedPercent:100,windowDurationMins:300,resetsAt:reset}},rateLimitResetCredits:{availableCount:1,credits:[{id:'fixture-credit',status:'available',expiresAt:reset+3600}]}}));
  let listener=await codex.start();const base='kuvo/agents/api/kuvo/limits';
  assert.equal((await request(listener,'POST',base+'/refresh',{})).status,200);
  const row=await until(async()=>{const d=(await request(listener,'GET',base)).json.data;return !d.refreshPending&&d.rows.find(r=>r.provider==='codex-cli'&&r.extras?.some(e=>e.kind==='resets'));},'Credit inventory did not arrive');
  const post=body=>request(listener,'POST',base+'/reset',body);
  const offer=await post({row:row.id});assert.equal(offer.status,200,offer.text);const confirm=offer.json.data.confirm;
  const held=path.join(codex.root,'codex-hold-reset-check');write(held,'');
  const pending=post({row:row.id,confirm}).catch(error=>error);
  const file=path.join(codex.home,'agents','limits-resets.json');const saved=await until(()=>{
    if(!fs.existsSync(file)||!codex.sent('account/rateLimits/read').some(m=>m.params?.excludeResetCreditDetails))return;
    return JSON.parse(fs.readFileSync(file,'utf8')).spends?.find(s=>s.state==='sending'&&s.target);
  },'The journal was not saved before the maker account check');
  assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,0);
  // A clean shutdown can finish a request that never reached its maker. Crash
  // only our fixture resident to exercise the durable unfinished request.
  await codex.crash();await pending;assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,0);
  assert.equal(JSON.parse(fs.readFileSync(file,'utf8')).spends.find(s=>s.id===confirm).state,'sending');
  fs.unlinkSync(held);listener=await codex.start();
  await until(async()=> (await request(listener,'GET',base)).json.data.rows.some(r=>r.id===row.id),'The admitted account did not return after restart');
  const done=await post({row:row.id,confirm});assert.equal(done.status,200,done.text);assert.equal(done.json.data.outcome,'reset',done.text);
  const asks=codex.sent('account/rateLimitResetCredit/consume');assert.equal(asks.length,1);assert.equal(asks[0].params.idempotencyKey,saved.request);assert.equal(asks[0].params.creditId,saved.target);
  assert.equal((await post({row:row.id,confirm})).json.data.outcome,'reset');assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,1);
});

test('a maker turns an expired credit away and a new offer can pick the next credit instead',async t=>{
  const codex=await scriptedCodex();t.after(()=>codex.close());
  const id='fixture-credit-expiry',token=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:id,chatgpt_user_id:'fixture-member'}})).toString('base64url'),'fixture'].join('.');write(path.join(codex.root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:token,account_id:id}}));
  const reset=Math.floor(Date.now()/1000)+7200,file=path.join(codex.root,'codex-limits.json'),outcome=path.join(codex.root,'codex-reset-answer.json');
  const credits=names=>write(file,JSON.stringify({accountId:id,rateLimits:{planType:'plus',primary:{usedPercent:100,windowDurationMins:300,resetsAt:reset}},rateLimitResetCredits:{availableCount:names.length,credits:names.map((id,i)=>({id,status:'available',expiresAt:reset+(i+1)*3600}))}}));
  credits(['soon','late']);const listener=await codex.start(),base='kuvo/agents/api/kuvo/limits';
  const refresh=async()=>{assert.equal((await request(listener,'POST',base+'/refresh',{})).status,200);return until(async()=>{const d=(await request(listener,'GET',base)).json.data;return !d.refreshPending&&d.rows.find(r=>r.provider==='codex-cli'&&r.extras?.some(e=>e.kind==='resets'));},'Credits did not arrive');};
  const row=(await refresh()).id,post=body=>request(listener,'POST',base+'/reset',body);
  const offer=await post({row});assert.equal(offer.status,200,offer.text);
  write(outcome,JSON.stringify({outcome:'noCredit'}));
  const rejected=await post({row,confirm:offer.json.data.confirm});assert.equal(rejected.status,200,rejected.text);assert.notEqual(rejected.json.data.outcome,'reset');assert.match(rejected.json.data.message,/nothing was used|no reset/i);
  assert.equal(codex.sent('account/rateLimitResetCredit/consume')[0].params.creditId,'soon');
  credits(['late']);await refresh();write(outcome,JSON.stringify({outcome:'reset'}));
  const next=await post({row});assert.equal(next.status,200,next.text);const done=await post({row,confirm:next.json.data.confirm});assert.equal(done.json.data.outcome,'reset');
  const asks=codex.sent('account/rateLimitResetCredit/consume');assert.equal(asks.length,2);assert.equal(asks[1].params.creditId,'late');assert.notEqual(asks[1].params.idempotencyKey,asks[0].params.idempotencyKey);
});

test('Always Allow is revoked when the account in a native slot changes and does not return with the old sign-in',async t=>{
  const codex=await scriptedCodex();t.after(()=>codex.close());const reset=Math.floor(Date.now()/1000)+7200;
  const sign=id=>{const token=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:id,chatgpt_user_id:'fixture-member'}})).toString('base64url'),'fixture'].join('.');write(path.join(codex.root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:token,account_id:id}}));write(path.join(codex.root,'codex-limits.json'),JSON.stringify({accountId:id,rateLimits:{planType:'plus',primary:{usedPercent:100,windowDurationMins:300,resetsAt:reset}},rateLimitResetCredits:{availableCount:1,credits:[{id:'fixture-credit',status:'available',expiresAt:reset+3600}]}}));};
  sign('fixture-first');const listener=await codex.start(),base='kuvo/agents/api/kuvo/limits';
  const refresh=async()=>{assert.equal((await request(listener,'POST',base+'/refresh',{})).status,200);return until(async()=>{const d=(await request(listener,'GET',base)).json.data;return !d.refreshPending&&d.rows.find(r=>r.provider==='codex-cli'&&r.extras?.some(e=>e.kind==='resets'));},'The account did not get credit inventory');};
  const first=await refresh(),always=await request(listener,'PUT',base+'/reset/always',{row:first.id,always:true});assert.equal(always.status,200,always.text);
  const offer=async row=>{const r=await request(listener,'POST',base+'/reset',{row});assert.equal(r.status,200,r.text);return r.json.data;};assert.equal((await offer(first.id)).always,true);
  sign('fixture-second');const second=await refresh();assert.notEqual(first.id,second.id);assert.equal((await offer(second.id)).always,false);
  sign('fixture-first');const back=await refresh();assert.equal(back.id,first.id);assert.equal((await offer(back.id)).always,false);assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,0);
});

test('a lost remote reset answer is recovered and two signed-in computers share and revoke the same allowance',{timeout:150000},async t=>{
  const http=await import('node:http'),fs=await import('node:fs');const {relayAddress}=await import('./adapter.mjs');
  const {computer,leases,relay}=await bench(t,{presenceEvents:true});
  const at=Date.now(),reset=Math.floor(at/1000)+7200,received=[],consumed=new Set();
  const creditList=[{id:'first',status:'available',expires_at:reset+3600},{id:'next',status:'available',expires_at:reset+7200}];
  let holder,caller;
  const maker=http.createServer((req,res)=>{
    const send=(status,value)=>{res.writeHead(status,{'Content-Type':'application/json'});res.end(JSON.stringify(value));};
    if(req.url==='/chatgpt'){send(200,{plan_type:'plus',rate_limit:{primary_window:{used_percent:100,limit_window_seconds:18000,reset_at:reset}},rate_limit_reset_credits:{available_count:creditList.length}});return;}
    if(req.url==='/chatgpt/resets'){send(200,{available_count:creditList.length,credits:creditList});return;}
    if(req.url==='/chatgpt/resets/consume'){
      let body='';req.on('data',chunk=>body+=chunk);req.on('end',()=>{
        const used=JSON.parse(body),requestId=used.redeem_request_id;
        received.push(used);
        if(consumed.has(requestId)){send(200,{code:'already_redeemed'});return;}
        consumed.add(requestId);send(200,{code:'reset'});
      });return;
    }
    send(404,{});
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const env=folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'});
  holder=await computer('ResetSource',undefined,env);caller=await computer('ResetVisitor',undefined,env);
  const sign=(credential,accountID='fixture-shared-reset')=>[{integrationID:'openai',active:true,value:{type:'oauth',access:credential,expires:at+3600000,metadata:{accountID}}}];
  setEngineCredentials(holder,sign('fixture-holder'));
  const base='kuvo/agents/api/kuvo/limits',sourceResident=holder.start(),source=holder.connect(await sourceResident.ready());
  const read=async call=>(await call('GET',base)).json.data;
  const refresh=async call=>{assert.equal((await call('POST',base+'/refresh',{})).status,200);return until(async()=>{const d=await read(call);return !d.refreshPending&&d.rows.find(r=>r.provider==='openai'&&r.extras?.some(e=>e.kind==='resets'&&e.usable));},'Reset inventory not available');};
  const row=await refresh(source);
  const setup=await source('GET','kuvo/setup'),invite=await source('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});assert.equal(invite.status,201,invite.text);await until(()=>leases.leaseFor(setup.json.setup),'Holder lease missing');
  const joined=await caller.join(invite.json.code);assert.equal(joined.code,0,joined.log);let resident=caller.start(),call=caller.connect(await resident.ready());
  const ownRow=async connection=>(await read(connection)).rows.find(r=>r.id===row.id);
  let remoteView;await until(async()=>{remoteView=await read(call);const r=remoteView.rows.find(r=>r.id===row.id);return r?.extras?.some(e=>e.kind==='resets'&&e.usable);},()=> 'Remote inventory did not arrive '+JSON.stringify(remoteView)+'\n'+resident.log()+'\n'+sourceResident.log(),30000,200);
  const offer=async connection=>{const r=await connection('POST',base+'/reset',{row:row.id});assert.equal(r.status,200,r.text);return r.json.data;};
  const ticket=await offer(call),address=box=>relayAddress(Buffer.from(JSON.parse(fs.readFileSync(path.join(box.home,'run','link.json'),'utf8')).secret,'base64url'));
  // The holder's input and maker answer are real; only the outgoing peer mail
  // is lost. Stop the visitor after the holder has durably recorded success.
  const drop=relay.intercept(address(holder),address(caller),()=>true);t.after(drop);
  const pending=call('POST',base+'/reset',{row:row.id,confirm:ticket.confirm},undefined,65000).catch(error=>error);
  await until(()=>{
    const file=path.join(holder.home,'agents','limits-resets.json');
    if(!fs.existsSync(file))return;
    return JSON.parse(fs.readFileSync(file,'utf8')).spends?.find(s=>s.state==='done'&&s.outcome==='reset');
  },'The holder did not complete the spend with its maker',30000,100);
  assert.equal(consumed.size,1);assert.equal(received.length,1);
  const journal=()=>JSON.parse(fs.readFileSync(path.join(caller.home,'agents','limits-resets.json'),'utf8')).spends;
  assert.ok(journal().some(s=>s.id===ticket.confirm&&s.state==='sending'));
  await resident.stop();await pending;drop();resident=caller.start();call=caller.connect(await resident.ready());
  await until(async()=>{const r=await ownRow(call);return r?.extras?.some(e=>e.kind==='resets'&&e.usable);},'Remote inventory did not return');
  const retry=await offer(call);assert.notEqual(retry.confirm,ticket.confirm);
  const done=await call('POST',base+'/reset',{row:row.id,confirm:retry.confirm});assert.equal(done.json.data.outcome,'reset');assert.equal(consumed.size,1);assert.equal(received.length,1);
  const settled=journal().filter(s=>s.row===row.id);assert.equal(settled.length,1);assert.equal(settled[0].id,ticket.confirm);assert.equal(settled[0].state,'done');assert.ok(settled[0].also.includes(retry.confirm));
  assert.equal((await call('POST',base+'/reset',{row:row.id,confirm:ticket.confirm})).json.data.outcome,'reset');

  // A second computer signs into the same maker account. Its local choice is
  // the same row, and a later off or a sign-in change is shared.
  setEngineCredentials(caller,sign('fixture-caller'));await refresh(call);
  await until(async()=>{const [a,b]=await Promise.all([ownRow(source),ownRow(call)]);return a?.boxes.length===2&&b?.boxes.length===2;},'Both holders not present',30000,100);
  const enabled=async connection=>(await ownRow(connection))?.extras?.find(e=>e.kind==='resets')?.agents===true;
  const toggle=(connection,on)=>connection('PUT',base+'/reset/always',{row:row.id,always:on});
  assert.equal((await toggle(call,true)).status,200);await until(async()=>await enabled(source)&&await enabled(call),'Allowance did not reach both holders');
  assert.equal((await toggle(source,false)).status,200);await until(async()=>!await enabled(call)&&!await enabled(source),'Off did not reach both holders');
  const unasked=await offer(call);assert.equal(unasked.always,false);const refused=await call('POST',base+'/reset',{row:row.id,confirm:unasked.confirm,unasked:true});assert.notEqual(refused.json.data.outcome,'reset');assert.equal(consumed.size,1);
  assert.equal((await toggle(call,true)).status,200);await until(async()=>await enabled(source),'Second allowance did not arrive');
  setEngineCredentials(caller,sign('fixture-new','fixture-other-account'));await refresh(call);
  await until(async()=>!await enabled(source),'Previous account allowance survived the sign-in change',30000,100);
  setEngineCredentials(caller,sign('fixture-caller'));await refresh(call);
  assert.equal(await enabled(call),false);assert.equal(await enabled(source),false);
});

// A stand-in for every Google host, which an Antigravity reading never reaches: what reached it,
// by path.
const googleNever=async t=>{
  const http=await import('node:http');const calls=[];
  const server=http.createServer((req,res)=>{calls.push(req.url);res.writeHead(500,{'Content-Type':'application/json'});res.end('{}');});
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{server.close(resolve);server.closeAllConnections();}));
  return {url:'http://127.0.0.1:'+server.address().port+'/',calls};
};
const agyEnv=(folder,google)=>({...antigravityOn(folder),KUVO_TEST_AG_PROC_ROOT:path.join(folder,'account','fixture-proc'),KUVO_TEST_USAGE_BASE:google.url});
// agy running for a box's Antigravity home, its own server as `/proc` shows it (Unix only), and the
// account signed in through agy (Kuvo's note). `answer(method, csrf)` says what the server answers.
const agyRunning=async(t,box,answer,{csrf='fixture-csrf',pid=4242}={})=>{
  const fs=await import('node:fs'),http=await import('node:http');
  const server=http.createServer((req,res)=>{
    const body=answer(req.url.split('/').at(-1),req.headers['x-codeium-csrf-token']);
    res.writeHead(body?200:404,{'Content-Type':'application/json'});res.end(JSON.stringify(body??{}));
  });
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{server.close(resolve);server.closeAllConnections();}));
  const profile=path.join(box.home,'agents','antigravity','profile');
  write(path.join(profile,'antigravity-acp','kuvo-sign-in.json'),JSON.stringify({id:'fixture-agy-sign-in-'+pid}));
  const folder=path.join(box.env.KUVO_TEST_AG_PROC_ROOT,String(pid));
  write(path.join(folder,'cmdline'),'/bin/language_server\0--csrf_token\0'+csrf+'\0');
  write(path.join(folder,'environ'),'GEMINI_HOME='+profile+'\0');
  fs.mkdirSync(path.join(folder,'fd'),{recursive:true});
  fs.symlinkSync('socket:['+pid+']',path.join(folder,'fd','5'));
  write(path.join(folder,'net','tcp'),'sl local_address rem_address st tx_queue tr tm->when retrnsmt uid timeout inode\n0: 0100007F:'+server.address().port.toString(16).padStart(4,'0')+' 00000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 '+pid+'\n');
  return server;
};

// #5781: one Google account, signed in through agy on two computers, was a row per computer: agy
// said nothing of who it is. Each one's agy says it now (its address, hashed): one row, on both
// computers, with its limits, and it stays one while agy isn't running on one of them.
test('one Antigravity account on two computers is one row, by who agy says it is',{timeout:120000},async t=>{
  if(process.platform==='win32')return t.skip('The synthetic /proc fixture is Unix-only.');
  const {computer,leases}=await bench(t);
  const at=Date.now(),google=await googleNever(t);
  const studio=await computer('AgyStudio',undefined,folder=>agyEnv(folder,google));
  const lab=await computer('AgyLab',undefined,folder=>agyEnv(folder,google));
  const answer=(gemini,weekly)=>method=>method==='GetUserStatus'?{userStatus:{email:'Same.Account@example.invalid',name:'Fixture',userTier:{name:'Pro'}}}
    :{groups:[{displayName:'Gemini',buckets:[{bucketId:'gemini-5h',remainingFraction:gemini,resetTime:new Date(at+7200000).toISOString()},{bucketId:'gemini-weekly',remainingFraction:weekly,resetTime:new Date(at+5*86400000).toISOString()}]}]};
  await agyRunning(t,studio,answer(.9,.6));
  await agyRunning(t,lab,answer(.5,.55),{pid:4343});
  const base='kuvo/agents/api/kuvo/limits';
  const main=studio.connect(await studio.start().ready());
  const refresh=async call=>{
    assert.equal((await call('POST',base+'/refresh',{})).status,200);
    return until(async()=>{const data=(await call('GET',base)).json.data;return !data.refreshPending&&data.rows.some(r=>r.provider==='antigravity'&&r.windows?.length)&&data;},'Antigravity did not settle',20000,100);
  };
  const own=(await refresh(main)).rows.find(r=>r.provider==='antigravity');
  assert.ok(own.identity,'agy said who the account is');
  const setup=await main('GET','kuvo/setup');
  const invite=await main('POST','kuvo/computers/add/code',{},{'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'The main did not claim its relay lease');
  const joined=await lab.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  const call=lab.connect(await lab.start().ready());
  await refresh(call);
  let last;
  const one=async call=>{
    const rows=(last=(await call('GET',base)).json.data).rows.filter(r=>r.service==='antigravity');
    return rows.length===1&&rows[0].boxes?.length===2&&rows[0];
  };
  const seen=await until(()=>one(main),()=>'Studio shows the account more than once: '+JSON.stringify(last?.rows?.filter(r=>r.service==='antigravity')),30000,250);
  await until(()=>one(call),()=>'Lab shows the account more than once: '+JSON.stringify(last?.rows?.filter(r=>r.service==='antigravity')),30000,250);
  assert.equal(seen.identity,own.identity);
  assert.deepEqual(seen.windows.map(w=>w.id).sort(),['gemini-5h','gemini-weekly']);
  // agy stops on Lab: its next read can't say who the account is, and the row stays one.
  (await import('node:fs')).rmSync(path.join(lab.env.KUVO_TEST_AG_PROC_ROOT,'4343'),{recursive:true});
  await refresh(main);
  assert.equal((await call('POST',base+'/refresh',{})).status,200);
  await until(async()=>{const data=(await call('GET',base)).json.data;return !data.refreshPending;},'Lab did not read again',20000,100);
  const still=await until(()=>one(call),()=>'Lab split the account once agy stopped: '+JSON.stringify(last?.rows?.filter(r=>r.service==='antigravity')),30000,250);
  assert.equal(still.identity,own.identity);
  await until(()=>one(main),()=>'Studio split the account once Lab’s agy stopped: '+JSON.stringify(last?.rows?.filter(r=>r.service==='antigravity')),30000,250);
  assert.deepEqual(google.calls,[]);
});

test('Antigravity generation stores price the shared expected days and ignore older and unowned profiles',async t=>{
  const fs=await import('node:fs');const {DatabaseSync}=await import('node:sqlite');
  const corpus=JSON.parse(fs.readFileSync(new URL('../../box/test/fixtures/usage/antigravity-blobs.json',import.meta.url),'utf8'));
  const {computer}=await bench(t);const box=await computer('AntigravityBlobHistory',undefined,isolated);
  const day=86400000,shift=Math.floor(Date.now()/day)*day-2*day-Date.parse('2026-11-12T00:00:00Z');
  const varint=n=>{const out=[];while(n>=128){out.push((n%128)|128);n=Math.floor(n/128);}out.push(n);return Buffer.from(out);};
  const shifted=(hex,each,offset)=>{
    const raw=Buffer.from(hex,'hex'),time=each.expected?.timestampSeconds;if(time===undefined)return raw;
    const from=varint(time),to=varint(time+offset/1000);assert.equal(from.length,to.length);
    const index=raw.indexOf(from);if(index<0)return raw;to.copy(raw,index);return raw;
  };
  const owned=path.join(box.home,'agents','antigravity','profile','antigravity-acp','conversations');
  const writeStore=(folder,name,cases,offset)=>{
    fs.mkdirSync(folder,{recursive:true});const file=path.join(folder,name+'.db'),db=new DatabaseSync(file);
    db.exec('CREATE TABLE gen_metadata(idx INTEGER PRIMARY KEY,data BLOB);CREATE TABLE steps(idx INTEGER PRIMARY KEY,metadata BLOB)');
    for(const [idx,each] of cases.entries()){
      db.prepare('INSERT INTO gen_metadata VALUES(?,?)').run(idx,shifted(each.hex,each,offset));
      if(each.stepHex)db.prepare('INSERT INTO steps VALUES(?,?)').run(idx,shifted(each.stepHex,each,offset));
    }
    db.close();return file;
  };
  const source=writeStore(owned,'shared',corpus.cases,shift);
  writeStore(owned,'old',[corpus.cases[0]],shift-40*day);
  writeStore(path.join(box.env.HOME,'other-profile','antigravity-acp','conversations'),'foreign',[corpus.cases[0]],shift);
  write(path.join(box.home,'agents','usage','pricing','litellm.json'),JSON.stringify({models:{'gemini-3.6-flash':{i:1,o:4,cw:1,cr:.25,longThreshold:200000}}}));
  write(path.join(box.home,'agents','usage','pricing','supplement.json'),JSON.stringify({pricing:{},alias_rules:[],updated_at:'2099-01-01'}));
  const before=fs.statSync(source),bytes=fs.readFileSync(source);
  const call=box.connect(await box.start().ready()),base='kuvo/agents/api/kuvo/usage';
  assert.equal((await call('POST',base+'/refresh?zone=UTC',{})).status,200);
  const days=async()=>{const r=await call('GET',base+'?zone=UTC');assert.equal(r.status,200,r.text);return r.json.data.totals.antigravity?.filter(d=>d.tokens||d.unknown)??[];};
  const expected=corpus.days.map(d=>({date:new Date(Date.parse(d.date)+shift).toISOString().slice(0,10),tokens:d.tokens,cost:d.cost,models:[d.model],unknown:d.unknown}));
  const got=await until(async()=>{const rows=await days();return rows.reduce((n,d)=>n+d.tokens,0)===expected.reduce((n,d)=>n+d.tokens,0)&&rows;},'The shared generation days did not arrive');
  assert.deepEqual(got.map(d=>({date:d.date,tokens:d.tokens,cost:d.cost,models:d.models.map(m=>m.model),unknown:d.unknown})),expected);
  assert.deepEqual(await days(),got);
  const after=fs.statSync(source);assert.equal(after.mtimeMs,before.mtimeMs);assert.equal(after.size,before.size);assert.deepEqual(fs.readFileSync(source),bytes);
});

test('Cursor account-wide history on two computers is one account even without a subscription',{timeout:120000},async t=>{
  const http=await import('node:http'), crypto=await import('node:crypto');
  const {computer,leases}=await bench(t);
  const at=Date.now(),day=86400000,today=Math.floor(at/day)*day,user='fixture-wide-user';
  const access=key=>['e30',Buffer.from(JSON.stringify({sub:'auth0|'+user,exp:Math.floor(at/1000)+3600,key})).toString('base64url'),'fixture'].join('.');
  const asks=[];
  const maker=http.createServer((req,res)=>{
    const send=value=>{res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify(value));};
    if(req.url==='/cursor/exchange'){const key=req.headers.authorization?.slice(7);assert.ok(['studio-key','lab-key'].includes(key));send({accessToken:access(key)});return;}
    if(req.url==='/cursor/GetCurrentPeriodUsage'){send({enabled:false});return;}
    if(req.url==='/cursor/dashboard/get-filtered-usage-events'){
      const key=['studio-key','lab-key'].find(key=>req.headers.cookie==='WorkosCursorSessionToken='+user+'%3A%3A'+access(key));assert.ok(key);
      let body='';req.on('data',chunk=>body+=chunk);req.on('end',()=>{
        const start=Number(JSON.parse(body).startDate);asks.push([key,start]);
        send({totalUsageEventsCount:start===today?1:0,usageEventsDisplay:start===today?[{timestamp:String(today+1000),model:'composer-2',tokenUsage:{inputTokens:100,outputTokens:10,cacheReadTokens:5}}]:[]});
      });return;
    }
    send({});
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const config=folder=>({...isolated(folder),KUVO_TEST_CURSOR_HISTORY:'1',KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'});
  const studio=await computer('CursorStudio',undefined,config), lab=await computer('CursorLab',undefined,config);
  const seed=(box,key)=>write(path.join(box.home,'agents','cursor','auth.json'),JSON.stringify({apiKey:key}));
  seed(studio,'studio-key');
  const first=studio.start(),main=studio.connect(await first.ready());
  const setup=await main('GET','kuvo/setup');const invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'Cursor Studio did not claim setup');
  const joined=await lab.join(invite.json.code);assert.equal(joined.code,0,joined.log);seed(lab,'lab-key');
  const second=lab.start(),other=lab.connect(await second.ready());
  const route='kuvo/agents/api/kuvo/usage?zone=UTC', limits='kuvo/agents/api/kuvo/limits';
  const id=crypto.createHash('sha256').update('kuvo-code plan limits account v1\ncursor:'+user).digest('hex').slice(0,16);
  const read=async call=>{const r=await call('GET',route);assert.equal(r.status,200,r.text);return r.json.data.rows.filter(row=>row.provider==='cursor');};
  const plan=async call=>{const r=await call('GET',limits);assert.equal(r.status,200,r.text);return r.json.data;};
  await main('POST',limits+'/refresh',{});await other('POST',limits+'/refresh',{});
  await until(async()=>{const a=await plan(main),b=await plan(other);return [a,b].every(d=>d.accounts.some(account=>account.provider==='cursor'&&account.identity===id&&account.windows.length===0)&&!d.rows.some(row=>row.service==='cursor'));},'No-subscription Cursor account identity did not converge',30000,100);
  await until(async()=>{const a=await read(main),b=await read(other);return a.length===1&&b.length===1&&a[0].id==='cursor#'+id&&b[0].id===a[0].id&&[a[0],b[0]].every(row=>row.accountWide&&row.days.reduce((n,d)=>n+d.tokens,0)===115);},'Account-wide history did not converge on one counted account',30000,100);
  assert.ok(asks.length>0);
  for(const call of [main,other]){const data=await plan(call);assert.ok(!data.rows.some(row=>row.service==='cursor'));assert.ok(!data.rail.some(item=>item.key==='cursor'));}
});

test('Cursor shares the plan and history exchange, renews a page once and holds both readers off',async t=>{
  const {computer}=await bench(t);const http=await import('node:http'),fs=await import('node:fs');const {DatabaseSync}=await import('node:sqlite');
  const at=Date.now(),day=86400000,today=Math.floor(at/day)*day;let key='fixture-cursor-shared',user='fixture-shared-user',exchange=0,mode='renew-page',pages=0;
  const calls=[];
  const access=seq=>['e30',Buffer.from(JSON.stringify({sub:'auth0|'+user,exp:Math.floor(at/1000)+3600,seq})).toString('base64url'),'fixture'].join('.');
  const maker=http.createServer((req,res)=>{
    calls.push(req.url);
    const send=(status,value,headers={})=>{res.writeHead(status,{'Content-Type':'application/json',...headers});res.end(JSON.stringify(value));};
    if(req.url==='/cursor/exchange'){assert.equal(req.headers.authorization,'Bearer '+key);exchange++;if(mode==='exchange-hold'){send(429,{}, {'Retry-After':'600'});return;}send(200,{accessToken:access(exchange)});return;}
    if(req.url==='/cursor/GetCurrentPeriodUsage'){if(mode==='no-header'){send(429,{});return;}send(200,{enabled:true,planUsage:{limit:100,totalPercentUsed:20}});return;}
    if(req.url==='/cursor/GetPlanInfo'){if(mode==='optional-hold'){send(429,{}, {'Retry-After':'600'});return;}send(200,{planInfo:{planName:'pro'}});return;}
    if(req.url==='/cursor/dashboard/get-filtered-usage-events'){
      const old=req.headers.cookie==='WorkosCursorSessionToken='+user+'%3A%3A'+access(1);pages++;
      let body='';req.on('data',chunk=>body+=chunk);req.on('end',()=>{
        if(mode==='renew-page'&&old){send(401,{});return;}
        if(mode==='page-hold'){send(429,{}, {'Retry-After':'600'});return;}
        const start=Number(JSON.parse(body).startDate);
        send(200,{totalUsageEventsCount:start===today?1:0,usageEventsDisplay:start===today?[{timestamp:String(today+1000),model:'composer-2',tokenUsage:{inputTokens:100,outputTokens:10,cacheReadTokens:5}}]:[]});
      });return;
    }
    send(200,{});
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const config=folder=>({...isolated(folder),KUVO_TEST_CURSOR_HISTORY:'1',KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'});
  const box=await computer('CursorShared',undefined,config);const auth=path.join(box.home,'agents','cursor','auth.json');write(auth,JSON.stringify({apiKey:key}));
  let resident=box.start(),call=box.connect(await resident.ready());
  const limits='kuvo/agents/api/kuvo/limits',usage='kuvo/agents/api/kuvo/usage';
  const read=async()=>{const answer=await call('GET',usage+'?zone=UTC');return answer.json.data.rows.find(r=>r.provider==='cursor');};
  const refresh=async()=>{assert.equal((await call('POST',limits+'/refresh',{})).status,200);return until(async()=>{const data=(await call('GET',limits)).json.data;return !data.refreshPending&&data.rows.find(r=>r.provider==='cursor');},'Cursor plan did not settle',30000,100);};
  const plan=await refresh();assert.equal(plan.problem,undefined);
  await until(async()=> (await read())?.days.reduce((n,d)=>n+d.tokens,0)===115,'The renewed page did not reach history',30000,100);
  assert.equal(exchange,2,'The simultaneous plan/history readers share an initial and one renewed exchange');assert.ok(pages>32&&pages<=36);
  const beforeMalformed=calls.length;write(auth,'{');
  const unreadable=await refresh();assert.equal(unreadable.id,plan.id);assert.deepEqual(unreadable.windows,plan.windows);assert.equal(calls.length,beforeMalformed);
  write(auth,JSON.stringify({apiKey:key}));
  await resident.stop();mode='optional-hold';resident=box.start();call=box.connect(await resident.ready());const before=calls.length;const held=await refresh();assert.equal(held.problem,undefined);assert.ok(held.holdUntil>Date.now());assert.equal(held.windows[0].used,plan.windows[0].used);assert.ok(held.windows[0].read>=plan.windows[0].read);
  assert.ok(calls.includes('/cursor/GetPlanInfo'));assert.ok(!calls.slice(before).some(url=>url==='/cursor/GetCreditGrantsBalance'||url==='/cursor/GetSandUsageStatus'));
  assert.equal((await call('POST',usage+'/refresh?zone=UTC',{})).status,200);
  const sent=calls.length;await refresh();assert.equal(calls.length,sent);
  await resident.stop();
  // A different owned key is not held by the previous sign-in. No standalone Cursor app auth is read.
  fs.unlinkSync(auth);const app=path.join(box.env.HOME,'Library','Application Support','Cursor','User','globalStorage','storage.json');write(app,JSON.stringify({'cursorAuth/accessToken':'fixture-app-token'}));
  resident=box.start();call=box.connect(await resident.ready());
  assert.ok(!(await call('GET',limits)).json.data.rows.some(r=>r.provider==='cursor'));await call('POST',limits+'/refresh',{});await until(async()=>!(await read()),'Signed-out history stayed live');assert.equal(calls.length,sent);
  await resident.stop();key='fixture-no-retry-header';user='fixture-no-header-user';mode='no-header';write(auth,JSON.stringify({apiKey:key}));
  resident=box.start(undefined,{KUVO_TEST_CURSOR_HISTORY:''});call=box.connect(await resident.ready());
  const atHold=Date.now();const noHeader=await refresh();assert.equal(noHeader.problem.kind,'rate-limited');assert.ok(noHeader.problem.until>=atHold+300000-2000&&noHeader.problem.until<=Date.now()+300000+2000,JSON.stringify(noHeader.problem));
  await resident.stop();mode='exchange-hold';key='fixture-exchange-held';user='fixture-exchange-held-user';write(auth,JSON.stringify({apiKey:key}));
  const beforeExchange=exchange;resident=box.start();call=box.connect(await resident.ready());
  const heldExchange=await refresh();assert.equal(heldExchange.problem.kind,'rate-limited');assert.equal(exchange,beforeExchange+1);
  const exchangeSent=calls.length;await refresh();await call('POST',usage+'/refresh?zone=UTC',{});assert.equal(calls.length,exchangeSent);
  await resident.stop();mode='page-hold';key='fixture-pages-held';user='fixture-pages-held-user';write(auth,JSON.stringify({apiKey:key}));
  const beforePages=pages;resident=box.start();call=box.connect(await resident.ready());
  await until(()=>pages>beforePages,'No history page was attempted');
  await until(async()=>{const r=await refresh();return r.problem?.kind==='rate-limited';},'History hold did not reach plan',30000,100);
  assert.ok(pages-beforePages<=4,'The history asks no new page after its held round');
  const pageSent=calls.length;await refresh();await call('POST',usage+'/refresh?zone=UTC',{});assert.equal(calls.length,pageSent);
});

test('Cursor history parses the shared maker pages, prices ordinary context, and names model families',async t=>{
  const fs=await import('node:fs'),http=await import('node:http');const {computer}=await bench(t);
  const fixture=name=>JSON.parse(fs.readFileSync(new URL('../../box/test/fixtures/usage/'+name,import.meta.url),'utf8'));
  const expected=fixture('cursor-events-expected.json'),corpus=fixture('cursor-events.json');
  const day=86400000,today=Math.floor(Date.now()/day)*day,target=today-2*day,shift=target-Date.parse('2026-11-12T00:00:00Z');
  const shifted=corpus.pages.map(page=>({...page,usageEventsDisplay:page.usageEventsDisplay.map(event=>typeof event.timestamp==='number'||typeof event.timestamp==='string'&&/^\d+$/.test(event.timestamp)?{...event,timestamp:typeof event.timestamp==='number'?event.timestamp+shift:String(Number(event.timestamp)+shift)}:event)}));
  const at=Date.now(),user='fixture-cursor-corpus',key='fixture-cursor-page-key';const token=['e30',Buffer.from(JSON.stringify({sub:'auth0|'+user,exp:Math.floor(at/1000)+3600})).toString('base64url'),'fixture'].join('.');
  const requested=[];
  const maker=http.createServer((req,res)=>{
    const send=value=>{res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify(value));};
    if(req.url==='/cursor/exchange'){assert.equal(req.headers.authorization,'Bearer '+key);send({accessToken:token});return;}
    if(req.url==='/cursor/GetCurrentPeriodUsage'){send({enabled:true,planUsage:{limit:100,totalPercentUsed:10}});return;}
    if(req.url==='/cursor/GetPlanInfo'){send({planInfo:{planName:'pro'}});return;}
    if(req.url==='/cursor/dashboard/get-filtered-usage-events'){
      assert.equal(req.headers.cookie,'WorkosCursorSessionToken='+user+'%3A%3A'+token);
      let raw='';req.on('data',c=>raw+=c);req.on('end',()=>{const body=JSON.parse(raw),start=Number(body.startDate);requested.push([start,body.page]);
        if(start===target){send(shifted[body.page-1]);return;}
        if(start===target-day){send(shifted[2]);return;}
        if(start===target-2*day){send(shifted[3]);return;}
        send({totalUsageEventsCount:0,usageEventsDisplay:[]});
      });return;
    }
    send({});
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const box=await computer('CursorMakerCorpus',undefined,folder=>({...isolated(folder),KUVO_TEST_CURSOR_HISTORY:'1',KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  write(path.join(box.home,'agents','cursor','auth.json'),JSON.stringify({apiKey:key}));
  const folder=path.join(box.home,'agents','usage','pricing');for(const name of ['litellm','models-dev','supplement']){const data=fixture('pricing-cursor-'+name+'.json');if(name==='supplement')data.updated_at='2099-01-01';write(path.join(folder,name.replace('-','_')+'.json'),JSON.stringify(data));}
  const call=box.connect(await box.start().ready()),route='kuvo/agents/api/kuvo/usage?zone=UTC';
  const data=await until(async()=>{const r=await call('GET',route);assert.equal(r.status,200,r.text);return r.json.data.rows.find(r=>r.provider==='cursor')&&r.json.data;},'Cursor maker corpus did not reach history',30000,100);
  for(const days of [data.rows.find(r=>r.provider==='cursor').days,data.totals.cursor]){
    assert.deepEqual(days.map(d=>d.date),expected.days.map(d=>new Date(Date.parse(d.date+'T00:00:00Z')+shift).toISOString().slice(0,10)));
    for(const [index,d] of days.entries()){
      const want=expected.days[index];assert.equal(d.tokens,want.tokens);assert.ok(Math.abs(d.cost-want.cost)<1e-12);assert.deepEqual(d.unknown,want.unknown);
      assert.deepEqual(d.models.map(m=>[m.model,m.tokens,m.family??m.model]),want.models.map(m=>[m.model,m.tokens,m.family]));
      for(const [i,m] of d.models.entries())assert.ok(Math.abs(m.cost-want.models[i].cost)<1e-12);
    }
  }
  assert.deepEqual(requested.filter(([start])=>start===target).map(([,page])=>page),[1,2]);
});

test('OpenCode hosted usage prices the shared billed corpus and keeps known channels when a database is unreadable',async t=>{
  const fs=await import('node:fs'),{DatabaseSync}=await import('node:sqlite'),http=await import('node:http');const {computer}=await bench(t);
  const maker=http.createServer((req,res)=>{assert.equal(req.url,'/opencodeGo');assert.equal(req.headers.authorization,'Bearer fixture-go-hosted');res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify({usage:{rolling:{percent:25,resetsAt:new Date(Date.now()+3600000).toISOString()},weekly:{percent:12,resetsAt:new Date(Date.now()+4*86400000).toISOString()},monthly:{percent:8,resetsAt:new Date(Date.now()+20*86400000).toISOString()}}}));});
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const box=await computer('HostedCorpus',undefined,folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  const fixture=name=>new URL('../../box/test/fixtures/usage/'+name,import.meta.url);const expected=JSON.parse(fs.readFileSync(fixture('opencode-hosted-expected.json'),'utf8'));
  const today=Math.floor(Date.now()/86400000)*86400000,shift=today-2*86400000-Date.parse('2026-11-12T00:00:00Z');
  const folder=path.join(box.home,'data','opencode');fs.mkdirSync(folder,{recursive:true});
  // OpenCode waits for the reader, including when it creates a new channel while Kuvo runs.
  const writer=file=>{
    const db=new DatabaseSync(file);
    db.exec('PRAGMA busy_timeout=5000');
    return db;
  };
  const files=[];for(const [name,sql] of Object.entries(expected.databases)){
    const file=path.join(folder,name);files.push(file);const db=writer(file);db.exec('PRAGMA journal_mode=WAL;');
    db.exec(fs.readFileSync(fixture(sql),'utf8').replace(/\b1794\d{9}\b/g,s=>String(Number(s)+shift)));db.close();
    assert.ok(!fs.existsSync(file+'-wal'));assert.ok(!fs.existsSync(file+'-shm'));
  }
  setEngineCredentials(box,[{integrationID:'opencode-go',active:true,value:{type:'api',key:'fixture-go-hosted'}}]);
  const original=files.map(file=>[fs.statSync(file).mtimeMs,fs.readFileSync(file)]);
  let resident=box.start(),call=box.connect(await serving(resident));const base='kuvo/agents/api/kuvo/usage';
  const read=async()=>{const response=await call('GET',base+'?zone=UTC');assert.equal(response.status,200,response.text);return response.json.data;};
  const refresh=()=>call('POST',base+'/refresh?zone=UTC',{});
  const normalize=days=>days.filter(d=>d.models.length).map(d=>({date:d.date,tokens:d.tokens,cost:d.cost,models:d.models.map(m=>({model:m.model,tokens:m.tokens,cost:m.cost})).sort((a,b)=>a.model.localeCompare(b.model))}));
  const shifted=days=>days.map(d=>({...d,date:new Date(Date.parse(d.date+'T00:00:00Z')+shift).toISOString().slice(0,10),models:[...d.models].sort((a,b)=>a.model.localeCompare(b.model))}));
  await refresh();const first=await until(async()=>{const d=await read();return d.rows.filter(r=>r.service==='opencode').length===2&&d;},'Hosted corpus did not reach the route',30000,100);
  for(const provider of ['opencode-go','opencode']){const row=first.rows.find(r=>r.provider===provider);assert.equal(row.estimated,false);assert.deepEqual(normalize(row.days),shifted(expected.providers[provider]));}
  assert.deepEqual(normalize(first.totals.opencode),shifted(expected.days));
  assert.deepEqual(files.map(file=>[fs.statSync(file).mtimeMs,fs.readFileSync(file)]),original);
  const limits='kuvo/agents/api/kuvo/limits';assert.equal((await call('POST',limits+'/refresh',{})).status,200);
  const plan=await until(async()=>{const data=(await call('GET',limits)).json.data;return !data.refreshPending&&data.rows.find(r=>r.provider==='opencode-go'&&r.identity);},'The Go plan identity was not read');
  await until(async()=> (await read()).rows.some(r=>r.provider==='opencode-go'&&r.id===plan.id&&r.estimated===false),'Go history did not use its plan identity');
  // Both closed WAL databases were read; unrecognized files cannot replace them.
  write(path.join(folder,'opencode-broken.db'),'a database temporarily unreadable');
  const unrelated=writer(path.join(folder,'opencode-unrelated.db'));unrelated.exec('CREATE TABLE notes(id INTEGER)');unrelated.close();
  await refresh();assert.deepEqual(normalize((await read()).totals.opencode),normalize(first.totals.opencode));
  const bad=files.find(file=>file.endsWith('opencode-next.db')),good=files.find(file=>file.endsWith('opencode.db'));
  const priorBad=fs.readFileSync(bad);await resident.stop();write(bad,'a database unreadable on restart');
  resident=box.start();call=box.connect(await serving(resident));await refresh();
  await until(async()=>JSON.stringify(normalize((await read()).totals.opencode))===JSON.stringify(normalize(first.totals.opencode)),'Kept hosted spend did not survive unreadable channel at restart');
  const db=writer(good);db.prepare('INSERT INTO session_message VALUES (?,?,?,?,?,?,?)').run('m-new','s2','assistant',99,today-86400000,today-86400000,JSON.stringify({model:{providerID:'opencode-go',id:'glm-5.2'},cost:1,tokens:{input:10}}));db.close();
  const sum=data=>data.totals.opencode.reduce((n,d)=>n+d.cost,0);await refresh();await until(async()=>Math.abs(sum(await read())-sum(first)-1)<1e-12,'The readable channel update was blocked by an unreadable one');
  await resident.stop();write(bad,priorBad);resident=box.start();call=box.connect(await serving(resident));await refresh();
  await until(async()=>Math.abs(sum(await read())-sum(first)-1)<1e-12,'Recovered channel changed the total');
  await resident.stop();const priorGood=fs.readFileSync(good);write(bad,'unreadable channel one');write(good,'unreadable channel two');
  resident=box.start();call=box.connect(await serving(resident));await refresh();await until(async()=>Math.abs(sum(await read())-sum(first)-1)<1e-12,'When no channel can be read, kept usage must remain');
  await resident.stop();write(bad,priorBad);write(good,priorGood);resident=box.start();call=box.connect(await serving(resident));await refresh();await until(async()=>Math.abs(sum(await read())-sum(first)-1)<1e-12,'Both channels recovered without changing counts');
  await resident.stop();fs.unlinkSync(bad);fs.unlinkSync(good);resident=box.start();call=box.connect(await serving(resident));await refresh();
  await until(async()=>(await read()).rows.every(r=>r.service!=='opencode'),'Removing hosted databases left stale rows');
  const only=writer(good);only.exec('CREATE TABLE message(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER,time_updated INTEGER,data TEXT)');only.prepare('INSERT INTO message VALUES (?,?,?,?,?)').run('only-go','s1',today+1000,today+1000,JSON.stringify({role:'assistant',time:{completed:today+1000},providerID:'opencode-go',modelID:'glm-5.2',cost:1,tokens:{input:10}}));only.close();
  await refresh();await until(async()=>{const rows=(await read()).rows.filter(r=>r.service==='opencode');return rows.length===1&&rows[0].provider==='opencode-go'&&rows[0].days.reduce((n,d)=>n+d.tokens,0)===10;},'A provider without usage in this window must not get a history row');
});

test('Engine ChatGPT history prices the shared zero-billed corpus, including closed WAL and old sign-in files',async t=>{
  const fs=await import('node:fs'),{DatabaseSync}=await import('node:sqlite');const {computer}=await bench(t);
  const box=await computer('EngineCodexCorpus',undefined,isolated), folder=path.join(box.home,'data','opencode');fs.mkdirSync(folder,{recursive:true});
  const fixture=name=>JSON.parse(fs.readFileSync(new URL('../../box/test/fixtures/usage/'+name,import.meta.url),'utf8'));
  const expected=fixture('codex-engine-expected.json'),given=fixture(expected.rows),day=86400000,today=Math.floor(Date.now()/day)*day;
  const shift=today-2*day-Date.parse('2026-11-11T00:00:00Z'),oldReview=Date.parse('2026-10-02T00:00:00Z');
  const adjust=at=>Math.floor(at/day)*day===oldReview?today-5*day+(at%day):at+shift;
  const priceFolder=path.join(box.home,'agents','usage','pricing');
  for(const name of ['litellm','models-dev','supplement']){const raw=fixture('pricing-codex-'+name+'.json');if(name==='supplement')raw.updated_at='2099-01-01';write(path.join(priceFolder,name.replace('-','_')+'.json'),JSON.stringify(raw));}
  const auth=path.join(folder,'auth.json'),oauth={type:'oauth',access:'fixture-engine-corpus-only',refresh:'fixture-engine-corpus-renewal'};write(auth,JSON.stringify({openai:oauth}));
  const make=name=>{const d=new DatabaseSync(path.join(folder,name));d.exec('PRAGMA journal_mode=WAL; CREATE TABLE message(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER,time_updated INTEGER,data TEXT); CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,time_created INTEGER,time_updated INTEGER,data TEXT)');return d;};
  const one=make('opencode.db'),two=make('opencode-other.db');
  for(const [index,row] of given.entries()){
    // The shared SQL projection orders cache buckets before output and reasoning.
    const [at,cost,total,model,input,cacheRead,cacheWrite,output,reasoning,id]=row,when=adjust(at);
    const body={role:'assistant',time:{completed:when},providerID:'openai',modelID:model,tokens:{total,input,output,reasoning,cache:{read:cacheRead,write:cacheWrite}},cost};
    const db=index===1?two:one,call=id??'unnamed-review';
    db.prepare('INSERT INTO message VALUES (?,?,?,?,?)').run(call,'session',when,when,JSON.stringify(body));
  }
  one.close();two.close();fs.unlinkSync(path.join(box.home,'run','engine.json'));
  const files=['opencode.db','opencode-other.db'].map(name=>path.join(folder,name));assert.ok(files.every(file=>!fs.existsSync(file+'-wal')&&!fs.existsSync(file+'-shm')));
  const original=files.map(file=>fs.readFileSync(file));let resident=box.start(),call=box.connect(await resident.ready());const base='kuvo/agents/api/kuvo/usage';
  const read=async()=>{const response=await call('GET',base+'?zone=UTC');assert.equal(response.status,200,response.text);return response.json.data.rows.find(row=>row.provider==='openai');};
  const total=expected.days.reduce((n,d)=>n+d.tokens,0),row=await until(async()=>{const r=await read();return r?.days.reduce((n,d)=>n+d.tokens,0)===total&&r;},'Shared engine Codex corpus did not arrive',30000,100);
  const expectedDays=expected.days.map(d=>({...d,date:new Date(adjust(Date.parse(d.date+'T00:00:00Z'))).toISOString().slice(0,10),cost:d.date==='2026-10-02'?0:d.cost,models:d.models.map(m=>d.date==='2026-10-02'?{...m,cost:0}:m),unknown:expected.unknown[d.date]}));
  assert.deepEqual(row.days.map(d=>[d.date,d.tokens,d.unknown]),expectedDays.map(d=>[d.date,d.tokens,d.unknown]));
  for(const [i,d] of row.days.entries()){assert.deepEqual(d.models.map(m=>[m.model,m.tokens]),expectedDays[i].models.map(m=>[m.model,m.tokens]));assert.ok(Math.abs(d.cost-expectedDays[i].cost)<1e-12,JSON.stringify({actual:d,expected:expectedDays[i]}));for(const [m,want] of d.models.map((model,index)=>[model,expectedDays[i].models[index]]))assert.ok(Math.abs(m.cost-want.cost)<1e-12,JSON.stringify({actual:m,expected:want}));}
  assert.deepEqual(files.map(file=>fs.readFileSync(file)),original);
  // An API-key login is not the old ChatGPT subscription. Nothing of it is used or made visible.
  await resident.stop();write(auth,JSON.stringify({openai:{type:'api',key:'fixture-api-key'}}));resident=box.start();call=box.connect(await resident.ready());await until(async()=>!(await read()),'API-key credentials kept old subscription history');
  await resident.stop();write(auth,JSON.stringify({openai:oauth}));resident=box.start();call=box.connect(await resident.ready());await until(async()=> (await read())?.days.reduce((n,d)=>n+d.tokens,0)===total,'Restored legacy OAuth did not restore its history');
  // A busy or damaged channel is not a sign-out; retain known rows at restart.
  await resident.stop();write(files[1],'temporarily unreadable');resident=box.start();call=box.connect(await resident.ready());await until(async()=> (await read())?.days.reduce((n,d)=>n+d.tokens,0)===total,'An unreadable engine channel lost kept ChatGPT history');
  const changed=new DatabaseSync(files[0]);changed.prepare('INSERT INTO message VALUES (?,?,?,?,?)').run('after-unreadable','session',today+1000,today+1000,JSON.stringify({role:'assistant',time:{completed:today+1000},providerID:'openai',modelID:'gpt-5',cost:0,tokens:{total:15,input:10,output:5,reasoning:0,cache:{read:0,write:0}}}));changed.close();
  await call('POST',base+'/refresh?zone=UTC',{});await until(async()=> (await read())?.days.reduce((n,d)=>n+d.tokens,0)===total+15,'An unreadable engine channel blocked another channel’s new ChatGPT history');
  await resident.stop();const updated=fs.readFileSync(files[0]);write(files[0],'also temporarily unreadable');resident=box.start();call=box.connect(await resident.ready());await until(async()=> (await read())?.days.reduce((n,d)=>n+d.tokens,0)===total+15,'No readable engine channel must keep the prior ChatGPT history');
  await resident.stop();write(files[0],updated);write(files[1],original[1]);resident=box.start();call=box.connect(await resident.ready());await until(async()=> (await read())?.days.reduce((n,d)=>n+d.tokens,0)===total+15,'Recovered ChatGPT history was counted twice');
});

test('Codex’s running totals are folded through append, restart and complete log replacement',async t=>{
  const fs=await import('node:fs');const {computer}=await bench(t);const box=await computer('CodexRunningTotals',undefined,isolated),at=new Date(Date.now()-10000).toISOString();
  const file=path.join(box.env.CODEX_HOME,'sessions','rollout.jsonl'),start=[{type:'session_meta',timestamp:at,payload:{id:'fixture-running'}},{type:'turn_context',timestamp:at,payload:{model:'gpt-5'}}];
  const usage=(input,output)=>({type:'event_msg',timestamp:at,payload:{type:'token_count',info:{total_token_usage:{input_tokens:input,output_tokens:output,total_tokens:input+output}}}});
  const log=rows=>rows.map(JSON.stringify).join('\n')+'\n';write(file,log([...start,usage(100,10)]));
  let resident=box.start(),call=box.connect(await resident.ready());const base='kuvo/agents/api/kuvo/usage';
  const read=async()=>{const r=await call('GET',base+'?zone=UTC');assert.equal(r.status,200,r.text);return r.json.data.totals.codex.reduce((n,d)=>n+d.tokens,0);};
  const settle=async n=>{await call('POST',base+'/refresh?zone=UTC',{});await until(async()=>await read()===n,'Codex usage did not settle to '+n);};
  await settle(110);fs.appendFileSync(file,log([usage(150,20)]));await settle(170);
  await resident.stop();resident=box.start();call=box.connect(await resident.ready());await settle(170);
  fs.appendFileSync(file,log([usage(160,25)]));await settle(185);
  write(file,log([...start,usage(30,5)]));await settle(35);await resident.stop();resident=box.start();call=box.connect(await resident.ready());await settle(35);
});

test('The same ChatGPT identity merges native Codex and engine OAuth history, including completed compaction',async t=>{
  const fs=await import('node:fs'),{DatabaseSync}=await import('node:sqlite'),http=await import('node:http');const {computer}=await bench(t);
  const now=Date.now(),at=now-10000,account='fixture-combined-chatgpt',user='fixture-combined-user';
  const jwt=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:account,chatgpt_user_id:user}})).toString('base64url'),'fixture'].join('.');
  const maker=http.createServer((req,res)=>{res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify({plan_type:'plus',rate_limit:{primary_window:{used_percent:25,limit_window_seconds:18000,reset_at:Math.floor(now/1000)+3600}}}));});
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const box=await computer('CombinedChatGPT',undefined,folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  write(path.join(box.env.CODEX_HOME,'auth.json'),JSON.stringify({tokens:{access_token:jwt,account_id:account}}));
  const timestamp=new Date(at).toISOString();write(path.join(box.env.CODEX_HOME,'sessions','rollout.jsonl'),[{type:'session_meta',timestamp,payload:{id:'native-combined'}},{type:'turn_context',timestamp,payload:{model:'gpt-5'}},{type:'event_msg',timestamp,payload:{type:'token_count',info:{last_token_usage:{input_tokens:100,output_tokens:10,total_tokens:110}}}}].map(JSON.stringify).join('\n')+'\n');
  const folder=path.join(box.home,'data','opencode');fs.mkdirSync(folder,{recursive:true});const source=path.join(folder,'opencode.db'),db=new DatabaseSync(source);
  db.exec('CREATE TABLE migration(id TEXT PRIMARY KEY);CREATE TABLE credential(id TEXT PRIMARY KEY,integration_id TEXT,value TEXT,active INTEGER,time_created INTEGER,time_updated INTEGER);CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,time_created INTEGER,time_updated INTEGER,data TEXT)');
  db.prepare('INSERT INTO migration VALUES (?)').run('20260805200742_import_legacy_credentials');db.prepare('INSERT INTO credential VALUES (?,?,?,?,?,?)').run('chatgpt','openai',JSON.stringify({type:'oauth',access:jwt,refresh:'fixture-renewal',expires:now+3600000}),1,at-3600000,at-3600000);
  const add=(id,type,status,input)=>db.prepare('INSERT INTO session_message VALUES (?,?,?,?,?,?)').run(id,'engine-combined',type,at,at,JSON.stringify({status,time:{completed:at},model:{providerID:'openai',id:'gpt-5'},cost:0,tokens:{input,output:0}}));
  add('one','assistant',undefined,40);add('done-compact','compaction','completed',20);add('active-compact','compaction','running',999);db.close();fs.unlinkSync(path.join(box.home,'run','engine.json'));
  const call=box.connect(await box.start().ready()),base='kuvo/agents/api/kuvo/usage';
  const limits='kuvo/agents/api/kuvo/limits';await call('GET',limits);assert.equal((await call('POST',limits+'/refresh',{})).status,200);
  await until(async()=>{const r=await call('GET',limits);return !r.json.data.refreshPending&&r.json.data.accounts.some(a=>a.provider==='openai'&&a.identity);},'The engine OAuth identity was not confirmed',20000,100);
  await call('POST',base+'/refresh?zone=UTC',{});
  const read=async()=>{const r=await call('GET',base+'?zone=UTC');assert.equal(r.status,200,r.text);return r.json.data;};
  let last;const merged=await until(async()=>{last=await read();const rows=last.rows.filter(r=>r.service==='codex'&&r.days.length);return rows.length===1&&rows[0].days.reduce((n,d)=>n+d.tokens,0)===170&&rows[0];},()=> 'Native and engine history did not merge '+JSON.stringify(last),30000,100);
  assert.ok(merged.identity);assert.equal(merged.boxes.length,2);assert.ok(merged.boxes.some(b=>b.provider==='openai'));assert.ok(merged.boxes.some(b=>b.provider==='codex-cli'));
  const index=path.join(box.home,'agents','usage','insights-2.sqlite'),checkpoint=()=>{const d=new DatabaseSync(index,{readOnly:true});try{return d.prepare("SELECT key,body FROM state WHERE key LIKE 'scan/rust-engine-v1/%' ORDER BY key").all();}finally{d.close();}};
  const before=checkpoint();assert.ok(before.some(row=>!row.key.endsWith('/decoded')));
  await call('POST',base+'/refresh?zone=UTC',{});const after=checkpoint();
  // The durable decoded count describes the last committed change, not each
  // read-only refresh. A no-op refresh must not rewrite even its checkpoint.
  assert.deepEqual(after,before,'An unchanged engine database rewrote its checkpoint');
  const refreshed=await read();assert.equal(refreshed.rows.find(r=>r.service==='codex'&&r.days.length).days.reduce((n,d)=>n+d.tokens,0),170);
});

test('One Claude sign-in adds its history on two computers, then an account removed here leaves the other’s usage',{timeout:120000},async t=>{
  const {claudeEnvironment,stopFixtureHolders}=await import('./claude.mjs');const {isolatedEnv}=await import('./adapter.mjs');const {computer,leases}=await bench(t);
  const env=folder=>claudeEnvironment(boxBinary(),path.join(folder,'box'),{...isolatedEnv(folder),...isolated(folder)},{signedIn:true,turns:true});
  const studio=await computer('ClaudeHistoryStudio',undefined,env),lab=await computer('ClaudeHistoryLab',undefined,env),at=Date.now()-5000;
  const seed=(box,name,count,identity='fixture-shared-claude')=>{
    write(path.join(box.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'claude',id:'work',label:'Work'}]));
    const home=path.join(box.home,'agents','claude','accounts','work');
    write(path.join(home,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:identity,organizationUuid:'fixture-org'}}));
    write(path.join(home,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-'+name,expiresAt:at+3600000}}));
    write(path.join(home,'projects','project','native.jsonl'),JSON.stringify({timestamp:new Date(at).toISOString(),sessionId:'native-'+name,requestId:'req-'+name,message:{id:'native-call-'+name,model:'claude-opus-4-6',usage:{input_tokens:count,output_tokens:10}}})+'\n');
  };
  seed(studio,'studio',100);const first=studio.start(),main=studio.connect(await serving(first));
  const setup=await main('GET','kuvo/setup'),invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});assert.equal(invite.status,201,invite.text);await until(()=>leases.leaseFor(setup.json.setup),'Studio lease missing');
  const joined=await lab.join(invite.json.code);assert.equal(joined.code,0,joined.log);seed(lab,'lab',40);const second=lab.start(),other=lab.connect(await serving(second));
  const base='kuvo/agents/api/kuvo/usage',limits='kuvo/agents/api/kuvo/limits';
  const refresh=async connection=>{await connection('GET',limits);assert.equal((await connection('POST',base+'/refresh?zone=UTC',{})).status,200);};
  const read=async connection=>{const r=await connection('GET',base+'?zone=UTC');assert.equal(r.status,200,r.text);return r.json.data.rows.filter(row=>row.service==='claude'&&row.days.length);};
  await refresh(main);await refresh(other);
  for(const call of [main,other]){let last;await until(async()=>{last=await read(call);return last.length===1&&last[0].identity&&last[0].boxes.length===2&&last[0].days.reduce((n,d)=>n+d.tokens,0)===160;},()=> 'Claude peer history did not merge '+JSON.stringify(last),30000,100);}
  write(path.join(lab.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1}]));await refresh(other);
  for(const call of [main,other])await until(async()=>{const rows=await read(call);return rows.length===1&&rows[0].boxes.length===1&&rows[0].days.reduce((n,d)=>n+d.tokens,0)===110;},'Removed account’s history stayed in totals',30000,100);
  await Promise.all([first.stop(),second.stop()]);await Promise.all([stopFixtureHolders(studio.home),stopFixtureHolders(lab.home)]);
});

test('A newly available native call replaces a saved partial step before Insights applies its filters',async t=>{
  const {computer}=await bench(t);const box=await computer('InsightPlaceholder',undefined,isolated);
  const provider='claude-code@fixture',id='ses_placeholder_native',model={providerID:provider,id:'claude-opus-4-6'},at=Date.now()-5000;
  const home=path.join(box.home,'agents','claude','accounts','fixture'),log=path.join(home,'projects','project','native.jsonl'),session=path.join(box.home,'agents','sessions',id);
  write(path.join(box.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'claude',id:'fixture',label:'Fixture'}]));
  write(path.join(session,'session.json'),JSON.stringify({id,title:'Partial fixture',model,agent:'build',projectID:'fixture',time:{created:at-1000,updated:at+1000},location:{directory:box.home}}));
  write(path.join(session,'agent.json'),JSON.stringify({threads:{[provider]:{state:{claudeSession:'native-thread'}}}}));
  write(path.join(session,'messages.json'),JSON.stringify([{id:'step_fixture',type:'assistant',time:{created:at-1000,completed:at+1000},model,agent:'build',content:[]}]));
  const call=box.connect(await box.start().ready()),base='kuvo/agents/api/kuvo/insights',query='?period=7&zone=UTC';
  const view=async(filter='')=>{const r=await call('GET',base+query+filter);assert.equal(r.status,200,r.text);return r.json.data;};
  const ready=await call('GET',base+'/summary'+query+'&refresh=1');assert.equal(ready.status,200,ready.text);
  const before=await until(async()=>{const d=await view();return d.totals.partial===1&&d;},'The partial placeholder was not counted');
  assert.equal(before.totals.sessions,1);
  write(log,JSON.stringify({timestamp:new Date(at).toISOString(),sessionId:'native-thread',requestId:'req-fixture',message:{id:'native-call',model:model.id,usage:{input_tokens:100,output_tokens:10,cache_read_input_tokens:20}}})+'\n');
  await call('GET',base+'/summary'+query+'&refresh=1');
  const after=await until(async()=>{const d=await view();return d.totals.processed===130&&d;},'New native calls did not replace the partial placeholder');
  assert.equal(after.totals.calls,1);assert.equal(after.totals.sessions,1);assert.equal(after.totals.partial,0);
  const detail=await call('GET',base+'/sessions/'+id+query);assert.equal(detail.status,200,detail.text);assert.equal(detail.json.data.calls.length,1);assert.equal(detail.json.data.calls[0].tokenCount,110);assert.equal(detail.json.data.calls[0].partial,undefined);
  const origin=detail.json.data.calls[0].computer,account=detail.json.data.calls[0].account;
  if(origin)assert.equal((await view('&computer='+encodeURIComponent(origin))).totals.processed,130);
  if(account)assert.equal((await view('&account='+encodeURIComponent(account))).totals.processed,130);
});

test('Managed Codex observations join their own saved steps, including completed skill use',async t=>{
  const {computer}=await bench(t);const box=await computer('NativeInsightJoins',undefined,isolated),at=Date.now()-5000;
  const roots=path.join(box.home,'agents');write(path.join(roots,'accounts.json'),JSON.stringify([{formatVersion:1},{kind:'codex',id:'work',label:'Work'}]));
  const seed=(name,provider,stateField,native,modelID)=>{
    const id='ses_native_'+name,folder=path.join(roots,'sessions',id),model={providerID:provider,id:modelID};
    write(path.join(folder,'session.json'),JSON.stringify({id,title:'Native '+name,model,agent:'build',projectID:'fixture',time:{created:at-1500,updated:at+500},location:{directory:box.home}}));
    write(path.join(folder,'agent.json'),JSON.stringify({threads:{[provider]:{state:{[stateField]:native}}}}));
    write(path.join(folder,'messages.json'),JSON.stringify([{id:'step-'+name,type:'assistant',time:{created:at-1000,completed:at+500},model,agent:'build',content:[{type:'tool',id:'read',name:'Read',state:{status:'completed',input:{path:'.agents/skills/fixture/SKILL.md'},content:[]}}]}]));
    return id;
  };
  const codex=seed('codex','codex-cli@work','codexThread','native-codex','gpt-5'),timestamp=new Date(at).toISOString();
  const count={type:'event_msg',timestamp,payload:{type:'token_count',info:{total_token_usage:{input_tokens:100,cached_input_tokens:20,output_tokens:25,total_tokens:125}}}};
  write(path.join(roots,'codex','accounts','work','sessions','rollout.jsonl'),[{type:'session_meta',timestamp,payload:{id:'native-codex'}},{type:'turn_context',timestamp,payload:{model:'gpt-5'}},count,count].map(JSON.stringify).join('\n')+'\n');
  const call=box.connect(await box.start().ready()),base='kuvo/agents/api/kuvo/insights',q='?period=7&zone=UTC';
  await call('GET',base+'/summary'+q+'&refresh=1');
  await until(async()=>{const r=await call('GET',base+q);assert.equal(r.status,200,r.text);return r.json.data.totals.processed===125&&r.json.data.totals.calls===1;},'Codex calls did not join their own saved steps');
  for(const [id,count,provider] of [[codex,105,'codex']]){
    const response=await call('GET',base+'/sessions/'+id+q);assert.equal(response.status,200,response.text);const calls=response.json.data.calls;assert.equal(calls.length,1);assert.equal(calls[0].tokenCount,count);assert.equal(calls[0].provider,provider);assert.deepEqual(calls[0].skills,['fixture']);
  }
});

test('Historical provider slots and observed account IDs do not change when a local account signs into another identity',async t=>{
  const crypto=await import('node:crypto');const {computer}=await bench(t);const box=await computer('InsightAccountPin',undefined,isolated),at=Date.now()-5000;
  const auth=path.join(box.env.CODEX_HOME,'auth.json'),sign=id=>{const jwt=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:id,chatgpt_user_id:'fixture-member'}})).toString('base64url'),'fixture'].join('.');write(auth,JSON.stringify({tokens:{access_token:jwt,account_id:id}}));};
  sign('fixture-account-a');const pinned='codex#'+crypto.createHash('sha256').update('kuvo-code plan limits account v1\nchatgpt:fixture-account-a/fixture-member').digest('hex').slice(0,16);
  const model={providerID:'codex-cli',id:'gpt-5'},id='ses_account_pin',folder=path.join(box.home,'agents','sessions',id);
  write(path.join(folder,'session.json'),JSON.stringify({id,title:'Account pin',model,agent:'build',projectID:'fixture',time:{created:at-1500,updated:at},location:{directory:box.home}}));
  write(path.join(folder,'messages.json'),JSON.stringify(['legacy','observed'].map(call=>({id:call,type:'assistant',time:{created:at-1000,completed:at,...(call==='observed'?{usageAccount:pinned}:{})},model,agent:'build',tokens:{input:10,output:2,cache:{read:0,write:0}},content:[]}))));
  const call=box.connect(await box.start().ready()),base='kuvo/agents/api/kuvo/insights',q='?period=7&zone=UTC',route='kuvo/agents/api/kuvo/limits';
  const read=async()=>{const r=await call('GET',base+'/sessions/'+id+q);assert.equal(r.status,200,r.text);return r.json.data.calls;};
  await call('GET',route);await call('GET',base+'/summary'+q+'&refresh=1');
  const before=await until(async()=>{const rows=await read();return rows.length===2&&rows;},'Saved account history did not arrive');
  const accounts=rows=>rows.map(r=>r.account).sort();assert.ok(accounts(before).includes(pinned));const legacy=accounts(before).find(a=>a!==pinned);assert.ok(legacy?.endsWith('/codex-cli'));
  sign('fixture-account-b');await call('GET',route);await call('GET',base+'/summary'+q+'&refresh=1');assert.deepEqual(accounts(await read()),accounts(before));
  for(const account of [pinned,legacy]){const response=await call('GET',base+q+'&account='+encodeURIComponent(account));assert.equal(response.status,200,response.text);assert.equal(response.json.data.totals.tokens,12);}
});

test('A cold yearly Insights read and a price change do not hold the resident’s other routes',async t=>{
  const fs=await import('node:fs'),{DatabaseSync}=await import('node:sqlite');const {computer}=await bench(t);const box=await computer('ResponsiveInsights',undefined,isolated);
  const price=path.join(box.home,'agents','usage','pricing','litellm.json'),model='fixture-insight-price',rates=n=>JSON.stringify({models:{[model]:{i:n,o:2*n,cw:n,cr:.1*n}}});write(price,rates(1));
  const at=Date.now()-1000,headerModel={providerID:'claude-code',id:model};
  for(let i=0;i<100;i++){
    const id='ses_responsive_'+i,folder=path.join(box.home,'agents','sessions',id),when=at-i*86400000;
    write(path.join(folder,'session.json'),JSON.stringify({id,title:'Fixture '+i,model:headerModel,agent:'build',projectID:'fixture',time:{created:when-1000,updated:when},location:{directory:box.home}}));
    write(path.join(folder,'messages.json'),JSON.stringify([{id:'call-'+i,type:'assistant',time:{created:when-500,completed:when},model:headerModel,agent:'build',tokens:{input:100,output:50,cache:{read:500,write:2}},content:[]}]));
  }
  const call=box.connect(await serving(box.start())),base='kuvo/agents/api/kuvo/insights';
  await call('GET',base+'/summary?period=90&zone=UTC&refresh=1');
  const yearly=await call('GET',base+'?period=365&zone=UTC');assert.equal(yearly.status,200,yearly.text);assert.equal(yearly.json.data.totals.processed,65200);
  // A real concurrent writer is a common SQLite condition. The repricing
  // query can wait for it; an unrelated resident route must still answer.
  const db=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'));db.exec('PRAGMA busy_timeout=5000; BEGIN IMMEDIATE');
  let done=false,pending;
  try{
    write(price,rates(2));
    pending=call('GET','kuvo/agents/api/kuvo/usage?zone=UTC').then(r=>{done=true;return r;});
    const quick=await call('GET','kuvo/setup',undefined,undefined,2000);assert.equal(quick.status,200,quick.text);assert.equal(done,false,'The repricing read did not wait for the writer');
    db.exec('ROLLBACK');
  }finally{try{db.exec('ROLLBACK');}catch{}db.close();}
  const updated=await pending;assert.equal(updated.status,200,updated.text);
  const next=await call('GET',base+'?period=365&zone=UTC');assert.equal(next.status,200,next.text);assert.equal(next.json.data.totals.processed,65200);assert.ok(Math.abs(next.json.data.totals.cost-2*yearly.json.data.totals.cost)<1e-12,JSON.stringify({before:yearly.json.data.totals.cost,after:next.json.data.totals.cost}));
  // Start a recount while the index writer is occupied, then add a new call
  // and explicitly refresh again. That answer must include the later call.
  const beforeBusy=await call('GET',base+'/summary?period=90&zone=UTC&refresh=1');assert.equal(beforeBusy.status,200,beforeBusy.text);
  const busy=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'));busy.exec('PRAGMA busy_timeout=5000; BEGIN IMMEDIATE');
  let first,second;
  try{
    let finished=false;first=call('GET',base+'/summary?period=90&zone=UTC&refresh=1').then(r=>{finished=true;return r;});
    assert.equal((await call('GET','kuvo/setup',undefined,undefined,2000)).status,200);assert.equal(finished,false);
    const source=path.join(box.home,'agents','sessions','ses_responsive_0','messages.json'),prior=JSON.parse(fs.readFileSync(source,'utf8'));
    write(source,JSON.stringify([...prior,{...prior[0],id:'call-after-busy-recount',time:{created:Date.now()-100,completed:Date.now()}}]));
    const requested=Date.now();second=call('GET',base+'/summary?period=90&zone=UTC&refresh=1');busy.exec('ROLLBACK');
    const counted=await second;assert.equal(counted.status,200,counted.text);assert.ok(counted.json.data.countedAt>=requested,counted.text);
    assert.equal(counted.json.data.totals.tokens,beforeBusy.json.data.totals.tokens+652,counted.text);
    await first;
  }finally{try{busy.exec('ROLLBACK');}catch{}busy.close();}
  const finished=await call('GET',base+'?period=365&zone=UTC');assert.equal(finished.json.data.totals.processed,65852);
});

for(const viewFrom of ['current','old','manual-old','remote'])test(viewFrom==='current'?'two Codex holders rejudge saved windows and refresh idle readings before a manual refresh':viewFrom==='old'?'opening the rail on the older Codex holder keeps the newer week through an idle refresh':viewFrom==='manual-old'?'manual refresh on the older Codex holder refreshes the accepted week':'a manual refresh on the open rail refreshes a stale Codex reading from another computer',{timeout:120000},async t=>{
  const localHolder=viewFrom!=='remote';
  const {standInCodex}=await import('./codex.mjs');
  const {isolatedEnv,releasedStart,openLine}=await import('./adapter.mjs');
  const {createHash}=await import('node:crypto');
  const {computer,leases}=await bench(t);
  const now=Date.now(),hour=3600000,oldReset=Math.floor((now+8*hour)/1000),newReset=oldReset+3*86400;
  const env=folder=>{
    const env=isolatedEnv(folder),bin=standInCodex(env.HOME,{signedIn:false});
    const auth=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:'fixture-account',chatgpt_user_id:'fixture-user'}})).toString('base64url'),'fixture'].join('.');
    write(path.join(env.HOME,'.codex','auth.json'),JSON.stringify({tokens:{access_token:auth,account_id:'fixture-account'}}));
    return {...isolated(folder),CODEX_HOME:path.join(env.HOME,'.codex'),KUVO_CODEX_ROOT:env.HOME,PATH:[bin,process.platform==='win32'?path.join(env.SystemRoot,'System32'):'/usr/bin:/bin'].join(path.delimiter)};
  };
  const studio=await computer('OldCodex',undefined,env),lab=await computer('CurrentCodex',undefined,localHolder?env:isolated);
  const identity=createHash('sha256').update('kuvo-code plan limits account v1\nchatgpt:fixture-account/fixture-user').digest('hex').slice(0,16);
  const seed=(box,read,used,reset,checked=read)=>{
    write(path.join(box.home,'agents','limits.json'),JSON.stringify({accounts:{'codex-cli':{identity,plan:'Plus',checked,next:checked+600000,windows:[{id:'primary',used:.99,read,source:'usage',minutes:300,resetsAt:(oldReset+3600)*1000},{id:'secondary',used,read,source:'usage',minutes:10080,resetsAt:reset*1000}]}},holds:{}}));
    write(path.join(box.env.KUVO_CODEX_ROOT,'codex-limits.json'),JSON.stringify({rateLimits:{secondary:{usedPercent:used*100,windowDurationMins:10080,resetsAt:reset}}}));
  };
  seed(studio,now-(localHolder?22:19)*hour,localHolder?.99:.41,localHolder?oldReset:newReset,localHolder?now:now-19*hour);
  const mainListener=await studio.start(undefined,releasedStart(studio.home,studio.env)).ready(),main=studio.connect(mainListener);
  const setup=await main('GET','kuvo/setup'),invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);await until(()=>leases.leaseFor(setup.json.setup),'OldCodex lease missing');
  const joined=await lab.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  if(localHolder)seed(lab,now-19*hour,.41,newReset);
  const listener=await lab.start(undefined,releasedStart(lab.home,lab.env)).ready(),other=lab.connect(listener),base='kuvo/agents/api/kuvo/limits';
  const read=async call=>{const r=await call('GET',base);assert.equal(r.status,200,r.text);return r.json.data.rows.find(r=>r.id==='codex#'+identity);};
  for(const call of [main,other]){
    const row=await until(async()=>{const r=await read(call);return r?.boxes.length===(localHolder?2:1)&&r;},'Both Codex holders did not join the account');
    await t.test('the five-hour observation is more than five hours old',()=>assert.equal(row.rings.short,undefined));
    await t.test('the newer week wins over the stale earlier week',()=>{assert.equal(row.rings.long.used,.41);assert.equal(row.card.asOf[0].at,now-19*hour);assert.equal(row.usage.updatedAt,now-19*hour);});
  }
  // Opening the rail may start idle Codex to renew stale windows. Even an
  // immediate answer from the older holder cannot replace the newer week.
  const action=viewFrom==='old'||viewFrom==='manual-old'?main:other;
  if(viewFrom!=='manual-old'){
    const line=await openLine(viewFrom==='old'?mainListener:listener,'',base+'/events',{},30000);t.after(()=>line.close());
    assert.equal(line.status,200);
    const attention=await action('POST',base+'/attention',{});
    assert.equal(attention.status,200,attention.text);
    await until(async()=>!(await action('GET',base)).json.data.refreshPending,'Passive demand did not settle');
    if(localHolder){
      const heard=path.join((viewFrom==='old'?studio:lab).env.KUVO_CODEX_ROOT,'codex-heard.jsonl');
      await until(()=>fs.existsSync(heard)&&fs.readFileSync(heard,'utf8').includes('account/rateLimits/read'),
        'The stale local Codex account was never checked');
    }
    const accepted=await read(other);
    assert.equal(accepted.rings.long.used,.41);
    assert.equal(accepted.rings.long.resetsAt,newReset*1000);
  }
  // A distinct reading proves the manual request worked even after an idle refresh.
  const current=localHolder?lab:studio;
  write(path.join(current.env.KUVO_CODEX_ROOT,'codex-limits.json'),JSON.stringify({
    rateLimits:{secondary:{usedPercent:52,windowDurationMins:10080,resetsAt:newReset}},
  }));
  const refreshed=await action('POST',base+'/refresh',{});
  assert.equal(refreshed.status,200,refreshed.text);
  await until(async()=>{const row=await read(other);return row?.windows.some(w=>w.id==='secondary'&&w.used===.52&&w.read>=now)&&row;},'The manual refresh did not read the idle stale Codex account',20000,100);
  await until(async()=>{const row=await read(main);return row?.windows.some(w=>w.id==='secondary'&&w.used===.52&&w.read>=now);},'Fresh Codex reading did not reach the other computer',20000,100);
});

test('Cursor displays unified plan usage and keeps different failure reasons in the card and Ledger',async t=>{
  const http=await import('node:http'),{computer}=await bench(t);
  const at=Date.now(),calls=[];let mode='unified',planName='Ultra';
  const access=['e30',Buffer.from(JSON.stringify({sub:'auth0|fixture-user',exp:Math.floor(at/1000)+3600})).toString('base64url'),'fixture'].join('.');
  const maker=http.createServer((req,res)=>{
    calls.push(req.url);
    const send=(status,body)=>{res.writeHead(status,{'Content-Type':'application/json'});res.end(JSON.stringify(body));};
    if(req.url==='/cursor/exchange'){
      if(mode==='expired'){send(401,{});return;}
      send(200,{accessToken:access});return;
    }
    if(req.url==='/cursor/GetCurrentPeriodUsage'){
      if(mode==='connection'){req.socket.destroy();return;}
      if(mode==='refused'){send(503,{});return;}
      if(mode==='changed'){send(200,{unexpected:true});return;}
      send(200,{enabled:true,billingCycleStart:String(at-60000),billingCycleEnd:String(at+7*86400000-60000),planUsage:{totalPercentUsed:23,autoPercentUsed:23}});return;
    }
    if(req.url==='/cursor/GetPlanInfo'){send(200,{isMerged:true,planInfo:{planName}});return;}
    if(req.url==='/cursor/GetComplatCreditBalance'){send(200,{usdRemainingCents:2345});return;}
    if(req.url==='/cursor/dashboard/v2/usage-status?scope=user'){send(200,{availability:'available',monthlyUsage:{usedCents:25,limitCents:500,periodStart:new Date(at-86400000).toISOString(),resetsAt:new Date(at+29*86400000).toISOString()}});return;}
    send(404,{});
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const box=await computer('CursorReading',undefined,folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  const auth=path.join(box.home,'agents','cursor','auth.json');
  write(auth,JSON.stringify({apiKey:'fixture-unified'}));
  const call=box.connect(await box.start().ready()),base='kuvo/agents/api/kuvo/limits';
  const refresh=async()=>{
    assert.equal((await call('POST',base+'/refresh',{})).status,200);
    return until(async()=>{const d=(await call('GET',base)).json.data;return !d.refreshPending&&d.rows.find(r=>r.provider==='cursor');},'Cursor reading did not settle');
  };
  const row=await refresh();assert.deepEqual(row.windows.map(w=>w.id),['total','on_demand']);assert.equal(row.balance.left,23.45);
  assert.equal(row.windows[1].amount.limit,5);
  assert.ok(!calls.some(url=>url.includes('GetSandUsageStatus')||url.includes('GetCreditGrantsBalance')));
  assert.equal(row.currentPlan,'Ultra');
  planName='Pro';const changed=await refresh();assert.equal(changed.currentPlan,'Pro');
  assert.match(changed.title,/Grok Build · Pro/);assert.equal(calls.filter(url=>url==='/cursor/GetPlanInfo').length,2);
  for(const [kind,reason,words] of [
    ['connection','connection',"Couldn't reach Grok Build's usage reader."],
    ['refused','request-refused','HTTP 503'],
    ['changed','invalid-response',"Grok Build's usage reader returned an answer Kuvo couldn't read."],
  ]){
    mode=kind;const result=await refresh();
    assert.equal(result.problem.reason,reason,JSON.stringify(result));
    assert.equal(result.currentPlan,undefined);assert.match(result.title,/Plan not checked/);
    assert.ok(result.card.note.includes(words),JSON.stringify(result.card));
    assert.equal(result.usage.status.words,result.card.note);
    assert.equal(result.windows[0].used,.23);
  }
  mode='expired';write(auth,JSON.stringify({apiKey:'fixture-expired'}));
  const expired=await refresh();
  assert.equal(expired.problem.kind,'expired');
  assert.equal(expired.usage.problemOn.name,'CursorReading');
  assert.ok(expired.card.note.includes('Sign-in expired on CursorReading'));
});

test('Claude uses its OAuth organization plan and rejects usage for a different signed-in account',async t=>{
  const http=await import('node:http');
  const {scriptedClaude}=await import('./claude.mjs');
  const org='00000000-0000-4000-8000-000000000001',account='fixture-profile-account';
  let tier='default_claude_max_5x';
  const maker=http.createServer((req,res)=>{
    const url=new URL(req.url,'http://127.0.0.1');
    const same=req.headers.authorization==='Bearer fixture-profile-first';
    res.writeHead(200,{'Content-Type':'application/json'});
    if(url.pathname==='/claude/oauth/profile'){
      res.end(JSON.stringify({account:{uuid:same?account:'fixture-different-account'},organization:{uuid:org,organization_type:'claude_max',rate_limit_tier:tier}}));
    }else{
      res.end('{}');
    }
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const claude=await scriptedClaude();t.after(()=>claude.close());
  claude.env.KUVO_TEST_USAGE_BASE='http://127.0.0.1:'+maker.address().port+'/';
  const own=claude.env.CLAUDE_CONFIG_DIR??=path.join(claude.env.HOME,'claude-config');
  write(path.join(own,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:account,organizationUuid:org,organizationType:'claude_pro',emailAddress:'profile@example.test'}}));
  const sign=token=>write(path.join(own,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:token,expiresAt:Date.now()+3600000}}));
  sign('fixture-profile-first');
  const reset=new Date(Date.now()+7200000).toISOString();
  const usage=used=>write(path.join(own,'claude-usage.json'),JSON.stringify({subscription_type:'pro',rate_limits_available:true,rate_limits:{five_hour:{utilization:used,resets_at:reset},seven_day:{utilization:19,resets_at:reset}}}));
  usage(23);
  const listener=await claude.start(),base='kuvo/agents/api/kuvo/limits';
  const read=async()=>{const r=await request(listener,'GET',base);assert.equal(r.status,200,r.text);return r.json.data;};
  const refresh=async()=>{const r=await request(listener,'POST',base+'/refresh',{});assert.equal(r.status,200,r.text);return until(async()=>{const data=await read();return !data.refreshPending&&data.rows.find(r=>r.provider==='claude-code');},'Claude plan did not settle');};
  const first=await refresh();
  assert.equal(first.plan,'Max');assert.equal(first.windows.find(w=>w.id==='five_hour').used,.23);
  // The same token, profile and running box; the maker upgraded its plan.
  tier='default_claude_max_20x';
  const upgraded=await refresh();
  assert.equal(upgraded.plan,'Ultra');assert.equal(upgraded.currentPlan,'Ultra');
  const name='Claude Code · Ultra · profile@example.test';
  assert.equal(upgraded.title,name);assert.equal(upgraded.card.title,name);
  const offered=await until(async()=>(await request(listener,'GET','kuvo/models/offered',undefined,{},45000)).json?.providers?.find(row=>row.id==='claude-code'&&row.account),'Claude was never offered after the plan changed');
  assert.equal(offered.account.name,name);assert.equal(offered.account.plan,'Ultra');
  const integrations=await request(listener,'GET','kuvo/agents/api/integration?deferVersions=1');
  assert.equal(integrations.status,200,integrations.text);
  const accountRow=integrations.json.data.find(row=>row.id==='claude-code');
  assert.equal(accountRow.metadata.accountName,name);assert.equal(accountRow.metadata.plan,'Ultra');
  tier='default_claude_max_5x';
  const downgraded=await refresh();
  assert.equal(downgraded.currentPlan,'Max');assert.match(downgraded.title,/Claude Code · Max/);
  // The native process itself must not report another organization's quota.
  const init=path.join(own,'claude-usage-account.json');
  write(init,JSON.stringify({accountUuid:account,organizationUuid:'fixture-different-org'}));
  usage(98);
  const wrongInit=await refresh();
  assert.equal(wrongInit.plan,undefined);assert.equal(wrongInit.currentPlan,undefined);assert.match(wrongInit.title,/Plan not checked/);assert.equal(wrongInit.windows.find(w=>w.id==='five_hour').used,.23);
  assert.equal(wrongInit.problem.kind,'failed');
  (await import('node:fs')).unlinkSync(init);
  // A token replacement can precede Claude Code's local OAuth profile update.
  // A different account's returned reading must not overwrite this one.
  sign('fixture-profile-other');usage(97);
  const refused=await refresh();
  assert.equal(refused.plan,undefined);assert.equal(refused.windows.find(w=>w.id==='five_hour').used,.23);
  assert.equal(refused.problem.kind,'failed');
});

test('a completed Claude turn reads its full plan without waiting for the limits feed',async t=>{
  const {scriptedClaude,result}=await import('./claude.mjs');
  const claude=await scriptedClaude({signedIn:true});t.after(()=>claude.close());
  const own=claude.env.CLAUDE_CONFIG_DIR??=path.join(claude.env.HOME,'claude-config');
  write(path.join(own,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:'fixture-turn-only',organizationUuid:'fixture-org',organizationType:'claude_max'}}));
  write(path.join(own,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-turn-only',expiresAt:Date.now()+3600000}}));
  const id='ses_claude_complete_usage',base='kuvo/agents/api/kuvo/limits';claude.seed(id);
  const listener=await claude.start(),reset=Math.floor(Date.now()/1000)+7200;
  write(path.join(own,'claude-usage.json'),JSON.stringify({subscription_type:'pro',rate_limits_available:true,rate_limits:{five_hour:{utilization:89,resets_at:reset},seven_day:{utilization:39,resets_at:reset+172800}}}));
  claude.script('warn',[{type:'rate_limit_event',rate_limit_info:{status:'allowed_warning',rateLimitType:'five_hour',utilization:.89,resetsAt:reset}},result(['$UUID'])]);
  await claude.prompt(id,'warn');await claude.idles(id);
  const get=async()=>{const r=await request(listener,'GET',base);assert.equal(r.status,200,r.text);return r.json.data.rows.find(r=>r.provider==='claude-code');};
  const complete=await until(async()=>{const r=await get();return r?.windows.some(w=>w.id==='seven_day')&&r;},'Finishing the turn did not read the complete Claude plan');
  assert.equal(complete.plan,'Max');
  assert.deepEqual(complete.windows.map(w=>[w.id,w.used,w.resetsAt]),[['five_hour',.89,reset*1000],['seven_day',.39,(reset+172800)*1000]]);
});

test('each Claude account refreshes its own plan across two computers with one shared and one separate subscription', {timeout:90000}, async t=>{
  const {claudeEnvironment,stopFixtureHolders}=await import('./claude.mjs');
  const {isolatedEnv}=await import('./adapter.mjs');
  const {computer,leases}=await bench(t);
  const env=folder=>claudeEnvironment(boxBinary(),path.join(folder,'box'),{...isolatedEnv(folder),...isolated(folder)},{signedIn:true,turns:true});
  const a=await computer('ClaudeMini',undefined,env),b=await computer('ClaudeLaptop',undefined,env);
  const at=Date.now(),session=at+7200000,week=at+3*86400000;
  const seed=(folder,id,tier,short,long,fable)=>{
    write(path.join(folder,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:id,organizationUuid:'org-'+id,organizationType:'claude_max',rateLimitTier:tier}}));
    write(path.join(folder,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-'+id,expiresAt:at+3600000}}));
    write(path.join(folder,'claude-usage.json'),JSON.stringify({subscription_type:'pro',rate_limits_available:true,rate_limits:{
      five_hour:{utilization:short,resets_at:new Date(session).toISOString()},
      seven_day:{utilization:long,resets_at:new Date(week).toISOString()},
      limits:[{kind:'weekly_scoped',scope:{model:{display_name:'Fable'}},percent:fable,resets_at:week}]
    }}));
  };
  seed(a.env.CLAUDE_CONFIG_DIR,'main','default_claude_max_20x',21,40,5);
  const other=path.join(a.home,'agents','claude','accounts','second');
  write(path.join(a.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'claude',id:'second',label:'Second'}]));
  seed(other,'second','default_claude_max_5x',7,19,0);
  const ar=a.start(),ac=a.connect(await ar.ready()),base='kuvo/agents/api/kuvo/limits';
  const setup=await ac('GET','kuvo/setup'),invite=await ac('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);await until(()=>leases.leaseFor(setup.json.setup),'Mini lease missing');
  const joined=await b.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  seed(b.env.CLAUDE_CONFIG_DIR,'main','default_claude_max_20x',21,40,5);
  const br=b.start(),bc=b.connect(await br.ready());
  const read=async call=>(await call('GET',base)).json.data;
  const refresh=async call=>{
    assert.equal((await call('POST',base+'/refresh',{})).status,200);
    return until(async()=>{const d=await read(call);return !d.refreshPending&&d;},'Claude read did not settle');
  };
  await refresh(ac);await refresh(bc);
  for(const call of [ac,bc]){
    const rows=await until(async()=>{
      const d=await read(call),rows=d.rows.filter(r=>r.service==='claude');
      return rows.length===2&&rows.every(r=>r.windows.length===3)&&rows.some(r=>r.boxes.length===2)&&rows;
    },'Both real Claude account rows did not arrive');
    const shared=rows.find(r=>r.boxes.length===2), separate=rows.find(r=>r.boxes.length===1);
    assert.equal(shared.plan,'Ultra');assert.equal(separate.plan,'Max');
    assert.notEqual(shared.id,separate.id);
    assert.deepEqual(shared.windows.map(w=>[w.id,w.used,w.minutes,w.resetsAt]),[['five_hour',.21,300,session],['seven_day',.4,10080,week],['seven_day_fable',.05,10080,week]]);
    assert.deepEqual(separate.windows.map(w=>[w.id,w.used,w.minutes,w.resetsAt]),[['five_hour',.07,300,session],['seven_day',.19,10080,week],['seven_day_fable',0,10080,week]]);
    // The raw/ledger values are all used (as OpenUsage); the rail's versioned
    // left fields are all remaining. No weekly/model-specific meter is inverted.
    for(const row of [shared,separate]){
      assert.deepEqual(row.usage.meters.filter(m=>m.window).map(m=>[m.window,m.value]),
        row.windows.map(w=>[w.id,Math.round(w.used*100)+'%']));
      assert.deepEqual(row.card.lines.map(l=>[l.window,Math.round(l.left*100),l.words[0].text]),
        row.windows.map(w=>[w.id,Math.round((1-w.used)*100),Math.round((1-w.used)*100)+'% left']));
    }

  }
  await Promise.all([ar.stop(),br.stop()]);
  await Promise.all([stopFixtureHolders(a.home),stopFixtureHolders(b.home)]);
});
